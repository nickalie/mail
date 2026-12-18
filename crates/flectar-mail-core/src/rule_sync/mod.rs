//! The two-way sync of rules with Gmail filters and Outlook rules (#238).
//! One rule syncs with exactly one server item. This module holds the
//! mapping both ways, the state that the sync keeps between passes, and the
//! pass, which runs in place of the one-way push when the user turns the
//! sync on for the provider. One pass serves both providers: [`Side`] tells
//! how each maps, and [`Server`] how each is written.
//!
//! The mapping keeps one rule for the round trip: a server item becomes a
//! rule only when the rule renders back to the same canonical item. Thus an
//! edit in the app never changes an item that the app can't read.
//!
//! The server is the store that the devices share: each device with the
//! sync on runs the same pass against it. What the pass changes on this
//! device goes to the activity log, with undo, under the tool [`TOOL`].

pub mod gmail;
mod merge;
pub mod outlook;
pub mod state;
pub mod switch;
pub mod view;

use crate::Core;
use crate::agent_rules::RuleChange;
use crate::db::repo;
use crate::db::repo::agent_activity::NewAgentActivity;
use crate::error::{CoreError, Result};
use crate::events::CoreEvent;
use crate::models::{
    AccountConfig, AgentActivity, AgentOutcome, MailRule, ReadOnlyWhy, RuleAction, RuleHere,
    RuleHereWhy, ServerRules, ServerRulesState, now_ms, roles,
};
use crate::server_rules::outlook::Graph;
use crate::server_rules::{Backend, backend};
use crate::sync::engine::SyncCtx;
use merge::Write;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use state::{Link, Local, State, SyncProvider};

/// The tool of the activity log entries of the sync.
pub const TOOL: &str = "rules-sync";
/// The agent of the entries of the sync with Gmail.
pub const GMAIL: &str = "Gmail";
/// The agent of the entries of the sync with Outlook.
pub const OUTLOOK: &str = "Outlook";
/// At most this many writes to the server in one pass. The rest go in the
/// next pass.
pub(crate) const MOST_WRITES: usize = 50;

/// What a sync did to a rule on this device, for the activity log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SyncEvent {
    /// The server changed the rule.
    Changed { name: String },
    /// The server deleted the rule.
    Deleted { name: String },
    /// A new server item became the rule.
    Added { name: String },
    /// The server had another version of the rule. The act on this device
    /// was newer and won: the server got the edit, as a new item when the
    /// server's version stays read-only, or lost the item of a rule turned
    /// off.
    LocalNewer { name: String },
    /// The server changed the rule after the edit on this device.
    ServerNewer { name: String },
    /// The server deleted the rule. The edit on this device was newer and
    /// kept it.
    KeptHere { name: String },
    /// The server changed the rule before it was deleted on this device.
    ChangedThenDeleted { name: String },
    /// The server changed the rule into one that rules can't express. The
    /// item stays on the server as it is, and the rule went.
    NowReadOnly { name: String, why: ReadOnlyWhy },
    /// An edit made the rule one that the server can't run, so its item
    /// went from the server. The rule stays on this device.
    Removed { name: String, why: RuleHereWhy },
    /// The first sync of the account merged both sides.
    #[serde(rename_all = "camelCase")]
    Merged {
        email: String,
        from_server: usize,
        from_device: usize,
        same: usize,
    },
    /// Outlook changed the order of the account's rules, and the rules
    /// here took it.
    Reordered { email: String },
    /// Outlook changed the order of the account's rules too. The order on
    /// this device was newer and won.
    OrderLocalNewer { email: String },
    /// A move of the account's rules on this device needs a change to the
    /// place of read-only Outlook rule `name`, which the app never changes.
    /// The rules went back to Outlook's order.
    MoveRefused { name: String },
}

/// An entry of the log of the sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncLogEntry {
    pub activity: AgentActivity,
    /// None for an entry that a newer version wrote another way. An entry
    /// keeps its event as long as the log keeps the entry.
    pub event: Option<SyncEvent>,
}

/// Keeps `event` of the sync with `agent`, with `change` for undo, in the
/// activity log at `now`.
fn log(
    conn: &Connection,
    agent: &str,
    account_id: i64,
    now: i64,
    event: &SyncEvent,
    change: Option<RuleChange>,
) -> Result<()> {
    let items = match event {
        SyncEvent::Merged {
            from_server,
            from_device,
            same,
            ..
        } => (from_server + from_device + same) as i64,
        _ => 1,
    };
    let entry = NewAgentActivity {
        occurred_at: now,
        agent: agent.into(),
        tool: TOOL.into(),
        account_id: Some(account_id),
        folder_id: None,
        items,
        outcome: AgentOutcome::Done,
        action_ids: Vec::new(),
        label_changes: Vec::new(),
        rule_change: change,
    };
    repo::agent_activity::record_noted(conn, &entry, Some(&serde_json::to_value(event)?))
}

/// Tells `value` from any other, its key order aside.
fn digest(value: &Value) -> String {
    let json = crate::server_rules::canonical(value).to_string();
    Sha256::digest(json.as_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The tabs of `rule`'s Show in actions, which stay on this device.
fn tabs(rule: &MailRule) -> Vec<String> {
    rule.actions
        .iter()
        .filter_map(|action| match action {
            RuleAction::ShowIn { tab } => Some(tab.clone()),
            _ => None,
        })
        .collect()
}

/// `rule`'s actions that the server can keep: all but Show in.
fn synced_actions(rule: &MailRule) -> Vec<&RuleAction> {
    rule.actions
        .iter()
        .filter(|action| !matches!(action, RuleAction::ShowIn { .. }))
        .collect()
}

/// How the rules of one account map to the items of its server.
#[derive(Debug, Clone)]
pub(crate) enum Side {
    Gmail(gmail::Context),
    Outlook(outlook::Context),
}

impl Side {
    fn provider(&self) -> SyncProvider {
        match self {
            Self::Gmail(_) => SyncProvider::Gmail,
            Self::Outlook(_) => SyncProvider::Outlook,
        }
    }

    /// The agent of the entries of the log.
    fn agent(&self) -> &'static str {
        match self {
            Self::Gmail(_) => GMAIL,
            Self::Outlook(_) => OUTLOOK,
        }
    }

    /// Whether the server changes an item in place, with the same id, and
    /// keeps the name, on or off, Stop here and the order of a rule, as
    /// Outlook does. Gmail filters can't change, and keep none of those.
    fn edits_in_place(&self) -> bool {
        matches!(self, Self::Outlook(_))
    }

    fn render(&self, rule: &MailRule) -> std::result::Result<Value, RuleHereWhy> {
        match self {
            Self::Gmail(context) => gmail::render(rule, context),
            Self::Outlook(context) => outlook::render(rule, context),
        }
    }

    fn canonical(&self, item: &Value) -> Value {
        match self {
            Self::Gmail(_) => gmail::canonical(item),
            Self::Outlook(context) => outlook::canonical(item, context),
        }
    }

    /// Why the server lets no app change `item`, if it does so: Outlook
    /// marks such rules. Gmail filters have no such mark.
    fn locked(&self, item: &Value) -> Option<ReadOnlyWhy> {
        match self {
            Self::Gmail(_) => None,
            Self::Outlook(_) => outlook::locked(item),
        }
    }

    fn parse(&self, item: &Value) -> std::result::Result<MailRule, ReadOnlyWhy> {
        match self {
            Self::Gmail(context) => gmail::parse(item, context),
            Self::Outlook(context) => outlook::parse(item, context),
        }
    }

    fn digest(&self, rule: &MailRule) -> String {
        match self {
            Self::Gmail(_) => gmail::digest(rule),
            Self::Outlook(_) => outlook::digest(rule),
        }
    }

    fn local(&self, rule: &MailRule) -> Local {
        match self {
            Self::Gmail(_) => gmail::local(rule),
            Self::Outlook(_) => outlook::local(rule),
        }
    }
}

/// The server of one account, as the pass reads and writes it.
#[derive(Clone, Copy)]
enum Server<'a> {
    Gmail(&'a crate::sync::gmail::Filters),
    Outlook(&'a Graph),
}

impl Server<'_> {
    async fn list(&self) -> Result<Vec<Value>> {
        match self {
            Self::Gmail(filters) => filters.list().await,
            Self::Outlook(graph) => graph.rules().await,
        }
    }

    /// Deletes item `id`, which may be gone already, and tells what the
    /// server did.
    async fn delete(&self, id: &str) -> Result<Updated> {
        let graph = match self {
            Self::Gmail(filters) => return filters.delete(id).await.map(|()| Updated::Done),
            Self::Outlook(graph) => graph,
        };
        match graph.delete_rule(id).await {
            Ok(()) => Ok(Updated::Done),
            // Outlook refuses the delete. The item stays doomed, so the next
            // pass tries again, and the writes after this one go on.
            Err(CoreError::Other(refused)) => {
                tracing::warn!(%refused, "Outlook refused to delete an inbox rule");
                Ok(Updated::Refused)
            }
            Err(error) => Err(error),
        }
    }

    /// Makes `item`, whose canonical form is `form`, for rule `rule_id`, and
    /// gives the id of the item that does it, or why the rule stays on this
    /// device.
    async fn create(
        &self,
        state: &State,
        rule_id: i64,
        item: &Value,
        form: &Value,
    ) -> Result<std::result::Result<String, RuleHereWhy>> {
        let graph = match self {
            Self::Gmail(filters) => return create(filters, state, rule_id, item, form).await,
            Self::Outlook(graph) => graph,
        };
        match graph.create_rule(item).await {
            Ok(made) => merge::id_of(&made)
                .map(|id| Ok(id.to_owned()))
                .ok_or_else(|| {
                    CoreError::Network("Microsoft made an inbox rule without an id".into())
                }),
            // Outlook refuses the rule. The next pass tries again, and the
            // writes after this one go on.
            Err(CoreError::Other(refused)) => {
                tracing::warn!(rule_id, %refused, "Outlook refused an inbox rule");
                Ok(Err(RuleHereWhy::Unsupported))
            }
            Err(error) => Err(error),
        }
    }

    /// Changes the fields of item `id` that `fields` holds, and tells what
    /// the server did. Only Outlook changes items.
    async fn update(&self, id: &str, fields: &Value) -> Result<Updated> {
        let Self::Outlook(graph) = self else {
            return Err(CoreError::Other("Gmail filters can't change".into()));
        };
        match graph.update_rule(id, fields).await {
            Ok(_) => Ok(Updated::Done),
            Err(CoreError::NotFound(_)) => Ok(Updated::Gone),
            // Outlook refuses the change. The next pass tries again, and the
            // writes after this one go on.
            Err(CoreError::Other(refused)) => {
                tracing::warn!(%refused, "Outlook refused a change to an inbox rule");
                Ok(Updated::Refused)
            }
            Err(error) => Err(error),
        }
    }
}

/// What the server did with a change to an item, or with its delete.
enum Updated {
    Done,
    /// The item is gone. A delete gives `Done` for it.
    Gone,
    /// The server refused the change, and the item stays as it was.
    Refused,
}

/// Whether the rules of `backend`'s accounts sync with the server: Gmail
/// filters or Outlook rules, as the user turned on.
pub(crate) async fn syncs(ctx: &SyncCtx, backend: Backend) -> Result<bool> {
    if backend == Backend::Sieve {
        return Ok(false);
    }
    ctx.db
        .read(move |conn| {
            let settings = repo::settings::get(conn)?;
            Ok(match backend {
                Backend::Gmail => settings.rules_sync_gmail,
                Backend::Outlook => settings.rules_sync_outlook,
                Backend::Sieve => false,
            })
        })
        .await
}

/// Test servers that stand in for Gmail, by the data folder of the core.
#[cfg(test)]
pub(crate) static TEST_GMAIL: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, String>>,
> = std::sync::LazyLock::new(Default::default);

/// Test servers that stand in for Microsoft Graph, by the data folder of
/// the core.
#[cfg(test)]
pub(crate) static TEST_GRAPH: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, String>>,
> = std::sync::LazyLock::new(Default::default);

/// The filters of Gmail account `config`.
pub(crate) fn filters(
    ctx: &SyncCtx,
    config: &AccountConfig,
) -> Result<crate::sync::gmail::Filters> {
    #[cfg(test)]
    if let Some(origin) = TEST_GMAIL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&ctx.paths.data_dir)
    {
        return crate::sync::gmail::Filters::with_base(ctx.clone(), config.clone(), origin);
    }
    crate::sync::gmail::Filters::new(ctx.clone(), config.clone())
}

/// Microsoft Graph for Outlook account `account_id`.
async fn graph(ctx: &SyncCtx, account_id: i64) -> Result<Graph> {
    #[cfg(test)]
    if let Some(origin) = TEST_GRAPH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&ctx.paths.data_dir)
    {
        return Graph::new(
            crate::net::proxy::Owner::App,
            &format!("{origin}/v1.0"),
            "token".into(),
        );
    }
    Graph::connect(ctx, account_id).await
}

/// Syncs account `config`'s rules with the items of its server, `backend`,
/// both ways, once the user lets the app change the account's settings
/// there, and gives where the rules run.
pub(crate) async fn sync(
    ctx: &SyncCtx,
    config: &AccountConfig,
    backend: Backend,
) -> Result<ServerRules> {
    let account_id = config.id;
    let mirror = ctx
        .db
        .read(move |conn| repo::server_rules::mirror(conn, account_id))
        .await?;
    let state = if mirror.refused {
        // Asking again would only loop through the same refusal.
        ServerRulesState::Failed(crate::server_rules::REFUSED.into())
    } else if !mirror.allowed {
        ServerRulesState::Allow
    } else {
        let passed = match backend {
            Backend::Gmail => {
                let filters = filters(ctx, config)?;
                pass(ctx, config, Server::Gmail(&filters)).await
            }
            Backend::Outlook => match graph(ctx, account_id).await {
                Ok(graph) => pass(ctx, config, Server::Outlook(&graph)).await,
                Err(error) => Err(error),
            },
            Backend::Sieve => Err(CoreError::Other("Sieve servers keep a script".into())),
        };
        return match passed {
            // The permission is gone, or the sign-in: allowing it again signs
            // in again too.
            Err(CoreError::NeedsReauth | CoreError::Auth(_)) => {
                stored(ctx, account_id, ServerRulesState::Allow).await
            }
            other => other,
        };
    };
    stored(ctx, account_id, state).await
}

/// Keeps that account `account_id`'s rules run in the app alone, for
/// `state`'s reason, and gives that.
async fn stored(ctx: &SyncCtx, account_id: i64, state: ServerRulesState) -> Result<ServerRules> {
    let checked = ServerRules {
        account_id,
        state,
        on_server: Vec::new(),
        here: Vec::new(),
        checked_at: now_ms(),
    };
    crate::server_rules::store(ctx, &checked, None).await?;
    Ok(checked)
}

/// Keeps `state` as account `account_id`'s. False when the sync stopped
/// since the plan of the pass: the pass then writes nothing more.
async fn save(ctx: &SyncCtx, account_id: i64, state: &State) -> Result<bool> {
    let state = state.clone();
    ctx.db
        .write(move |conn| state::replace(conn, account_id, &state))
        .await
}

/// The folders of Outlook account `account_id` with the ids that `graph`
/// gives them: those that rules use, and all when an inbox rule that Graph
/// `listed` files mail into another one.
async fn outlook_context(
    ctx: &SyncCtx,
    graph: &Graph,
    account_id: i64,
    listed: &[Value],
) -> Result<outlook::Context> {
    let (all, used) = ctx
        .db
        .read(move |conn| {
            Ok((
                repo::folders::list(conn, Some(account_id))?,
                repo::rules::target_folders(conn, account_id)?,
            ))
        })
        .await?;
    // The folders of the roles that rules file mail into by their role.
    let filing = [roles::ARCHIVE, roles::ALL, roles::TRASH, roles::SPAM];
    let (first, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|folder| {
        used.contains(&folder.id)
            || folder
                .role
                .as_deref()
                .is_some_and(|role| filing.contains(&role))
    });
    let mut ids = crate::server_rules::outlook::folder_ids(graph, &first).await?;
    let known = |id: &str| ids.iter().any(|(_, graph)| graph == id);
    let unknown = listed.iter().any(|item| {
        item.pointer("/actions/moveToFolder")
            .and_then(Value::as_str)
            .is_some_and(|id| !known(id))
    });
    if unknown {
        ids.extend(crate::server_rules::outlook::folder_ids(graph, &rest).await?);
    }
    let role_of = first
        .iter()
        .chain(&rest)
        .map(|folder| (folder.id, folder.role.clone()))
        .collect::<std::collections::HashMap<_, _>>();
    Ok(outlook::Context {
        account_id,
        folders: ids
            .into_iter()
            .map(|(local, graph)| outlook::Folder {
                local,
                graph,
                role: role_of.get(&local).cloned().flatten(),
            })
            .collect(),
    })
}

/// One pass of the sync of account `config`'s rules with `server`. A
/// switch-off does not wait for the pass: it takes the permission and the
/// state, and the pass stops when it finds one of them gone.
async fn pass(ctx: &SyncCtx, config: &AccountConfig, server: Server<'_>) -> Result<ServerRules> {
    let account_id = config.id;
    let listed = server.list().await?;
    // Gmail's labels are in the database, Outlook's folders in Graph.
    let outlook = match server {
        Server::Gmail(_) => None,
        Server::Outlook(graph) => Some(outlook_context(ctx, graph, account_id, &listed).await?),
    };
    let email = config.email.clone();
    let planned = ctx
        .db
        .write(move |conn| {
            let side = match outlook {
                Some(context) => Side::Outlook(context),
                None => Side::Gmail(gmail::Context::load(conn, account_id)?),
            };
            let tx = conn.transaction()?;
            // A consent that ends after the switch-off gives the permission
            // back, but not the switch.
            if !repo::server_rules::allowed(&tx, account_id)? || state::is_off(&tx, account_id)? {
                return Ok(None);
            }
            let plan = merge::plan(&tx, &side, account_id, &email, &listed, now_ms())?;
            state::write(&tx, account_id, &plan.state)?;
            tx.commit()?;
            Ok(Some((plan, side)))
        })
        .await?;
    let Some((plan, side)) = planned else {
        return stored(ctx, account_id, ServerRulesState::Runs).await;
    };
    if plan.changed || plan.first {
        ctx.bus.emit(CoreEvent::MailRulesChanged);
    }
    let mut state = plan.state;
    let mut here = plan.here;
    let written = write(
        ctx,
        account_id,
        server,
        &side,
        &mut state,
        plan.writes,
        &mut here,
    )
    .await;
    // What a write cut short did is in the state, which the next pass reads.
    let synced = save(ctx, account_id, &state).await?;
    // Settings shows the links, the read-only filters and the log too. A
    // pass can change them while the rules run where they did, and also when
    // a write fails.
    ctx.bus.emit(CoreEvent::ServerRulesChanged { account_id });
    if !synced {
        return stored(ctx, account_id, ServerRulesState::Runs).await;
    }
    written?;
    let checked = ctx
        .db
        .read(move |conn| where_rules_run(conn, &side, account_id, &state, &here))
        .await?;
    crate::server_rules::store(ctx, &checked, None).await?;
    Ok(checked)
}

/// Carries out `writes` on `server`, at most [`MOST_WRITES`], and keeps in
/// `state` what each did before the next one. Stops when the sync stopped. A
/// rule whose item the server refuses goes in `here`. The caller keeps the
/// last `state`.
async fn write(
    ctx: &SyncCtx,
    account_id: i64,
    server: Server<'_>,
    side: &Side,
    state: &mut State,
    writes: Vec<Write>,
    here: &mut Vec<RuleHere>,
) -> Result<()> {
    let mut done = 0;
    for write in writes {
        if !save(ctx, account_id, state).await? {
            break;
        }
        match write {
            Write::Delete(id) => {
                if done >= MOST_WRITES {
                    break;
                }
                done += 1;
                if !matches!(server.delete(&id).await?, Updated::Refused) {
                    state.doomed.retain(|doomed| *doomed != id);
                }
            }
            Write::Update {
                rule_id,
                server_id,
                fields,
                synced,
            } => {
                if done >= MOST_WRITES {
                    break;
                }
                done += 1;
                let updated = server.update(&server_id, &fields).await?;
                let at = state
                    .links
                    .iter()
                    .position(|link| link.rule_id == rule_id && link.server_id == server_id);
                match (updated, at) {
                    (Updated::Done, Some(at)) => {
                        let link = &mut state.links[at];
                        if let Some(synced) = synced {
                            link.server = synced.form;
                            link.rule = synced.digest;
                            link.local = synced.local;
                        }
                        if let Some(sequence) = fields.get("sequence").and_then(Value::as_i64) {
                            link.sequence = Some(sequence);
                            link.moving = None;
                        }
                        link.synced_at = now_ms();
                    }
                    // Gone from the server since the list. An edit here
                    // keeps the rule, which the next pass makes again; a
                    // move alone leaves the delete to the next pass.
                    (Updated::Gone, Some(at)) if synced.is_some() => {
                        state.links.remove(at);
                    }
                    // The link keeps what Outlook has, so the next pass
                    // tries again. Until then, Outlook runs the old version.
                    (Updated::Refused, _) if synced.is_some() => {
                        here.push(RuleHere {
                            rule_id,
                            why: RuleHereWhy::Unsupported,
                        });
                    }
                    _ => {}
                }
            }
            Write::Create {
                rule_id,
                item,
                digest,
                local,
                origin,
            } => {
                // A new filter for a linked rule replaces its filter, which
                // goes: two writes.
                let replaces = state.links.iter().any(|link| link.rule_id == rule_id);
                let writes = if replaces { 2 } else { 1 };
                if done + writes > MOST_WRITES {
                    break;
                }
                done += writes;
                let form = side.canonical(&item);
                // Should the answer get lost, the next pass knows what this
                // made.
                state.pending = Some(merge::pending(side, rule_id, &item, &digest, origin));
                if !save(ctx, account_id, state).await? {
                    break;
                }
                // An error keeps `pending`, which the next pass reads.
                let made = server.create(state, rule_id, &item, &form).await?;
                state.pending = None;
                let made = match made {
                    Ok(made) => made,
                    Err(why) => {
                        here.push(RuleHere { rule_id, why });
                        if side.edits_in_place() && !state.refused.contains(&rule_id) {
                            state.refused.push(rule_id);
                        }
                        continue;
                    }
                };
                state.refused.retain(|refused| *refused != rule_id);
                let now = now_ms();
                let sequence = item.get("sequence").and_then(Value::as_i64);
                let replaced = match state.links.iter_mut().find(|link| link.rule_id == rule_id) {
                    Some(link) => {
                        let old = std::mem::replace(&mut link.server_id, made.clone());
                        link.server = form;
                        link.rule = digest;
                        link.local = local;
                        link.synced_at = now;
                        link.sequence = sequence;
                        link.moving = None;
                        (old != made).then_some(old)
                    }
                    None => {
                        state.links.push(Link {
                            rule_id,
                            server_id: made,
                            server: form,
                            rule: digest,
                            local,
                            origin,
                            synced_at: now,
                            sequence,
                            moving: None,
                        });
                        None
                    }
                };
                if let Some(old) = replaced {
                    state.doomed.push(old.clone());
                    if !save(ctx, account_id, state).await? {
                        break;
                    }
                    if !matches!(server.delete(&old).await?, Updated::Refused) {
                        state.doomed.retain(|doomed| *doomed != old);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Makes `item`, whose canonical form is `form`, on Gmail for rule
/// `rule_id`, and gives the id of the filter that does it, or why the rule
/// stays on this device.
async fn create(
    filters: &crate::sync::gmail::Filters,
    state: &State,
    rule_id: i64,
    item: &Value,
    form: &Value,
) -> Result<std::result::Result<String, RuleHereWhy>> {
    let refused = match filters.create(item).await {
        Ok(made) => {
            return merge::id_of(&made)
                .map(|id| Ok(id.to_owned()))
                .ok_or_else(|| CoreError::Network("Gmail made a filter without an id".into()));
        }
        Err(CoreError::Other(refused)) => refused,
        Err(error) => return Err(error),
    };
    // Gmail keeps one filter of a kind, and refuses another ("Filter already
    // exists").
    let listed = filters.list().await?;
    let Some(there) = listed
        .iter()
        .find(|filter| gmail::canonical(filter) == *form)
        .and_then(merge::id_of)
    else {
        // Gmail refuses the filter for another reason. The next pass tries
        // again, and the writes after this one go on.
        tracing::warn!(rule_id, %refused, "Gmail refused a filter");
        return Ok(Err(RuleHereWhy::Unsupported));
    };
    let owner = state
        .links
        .iter()
        .find(|link| link.server_id == there)
        .map(|link| link.rule_id);
    if owner.is_some_and(|owner| owner != rule_id) || state.doomed.iter().any(|id| id == there) {
        // Another rule here does the same.
        return Ok(Err(RuleHereWhy::Twin));
    }
    // The user's own, or another device's: they become one.
    Ok(Ok(there.to_owned()))
}

/// Where account `account_id`'s rules run, as `state` links them, with the
/// rules that a pass found stay `here`.
fn where_rules_run(
    conn: &Connection,
    side: &Side,
    account_id: i64,
    state: &State,
    here: &[RuleHere],
) -> Result<ServerRules> {
    let mut checked = ServerRules {
        account_id,
        state: ServerRulesState::Runs,
        on_server: Vec::new(),
        here: Vec::new(),
        checked_at: now_ms(),
    };
    for rule in repo::rules::enabled_for(conn, account_id)? {
        // A reason from the pass comes first: when the server refuses the
        // new item of a linked rule, the server still runs its old version.
        let why = match here.iter().find(|found| found.rule_id == rule.id) {
            Some(found) => Some(found.why),
            None if state.links.iter().any(|link| link.rule_id == rule.id) => {
                checked.on_server.push(rule.id);
                continue;
            }
            None => side.render(&rule).err(),
        };
        // A rule without a reason waits for its write.
        if let Some(why) = why {
            checked.here.push(RuleHere {
                rule_id: rule.id,
                why,
            });
        }
    }
    Ok(checked)
}

/// The name of another rule that syncs with Gmail and makes the same filter
/// as `rule`, if `rule` is to sync with Gmail and the save makes that filter
/// new. Gmail keeps one filter of a kind.
pub(crate) fn gmail_twin(conn: &Connection, rule: &MailRule) -> Result<Option<String>> {
    let Some(account_id) = rule.account_id else {
        return Ok(None);
    };
    if !rule.enabled || !repo::settings::get(conn)?.rules_sync_gmail {
        return Ok(None);
    }
    let Some(config) = repo::accounts::get_config(conn, account_id)? else {
        return Ok(None);
    };
    if backend(&config) != Some(Backend::Gmail) {
        return Ok(None);
    }
    let Some(state) = state::read(conn, account_id, SyncProvider::Gmail, &config.email)? else {
        return Ok(None);
    };
    let context = gmail::Context::load(conn, account_id)?;
    let Ok(item) = gmail::render(rule, &context) else {
        return Ok(None);
    };
    let form = gmail::canonical(&item);
    let makes = |other: &MailRule| {
        other.account_id == Some(account_id)
            && other.enabled
            && gmail::render(other, &context).map(|item| gmail::canonical(&item))
                == Ok(form.clone())
    };
    // A rule that already made this filter, such as a twin that a pass left
    // on this device, can still change what stays on this device.
    if repo::rules::get(conn, rule.id)?.is_some_and(|before| makes(&before)) {
        return Ok(None);
    }
    for link in state.links.iter().filter(|link| link.rule_id != rule.id) {
        if let Some(other) = repo::rules::get(conn, link.rule_id)?
            && makes(&other)
        {
            return Ok(Some(other.name));
        }
    }
    Ok(None)
}

impl Core {
    /// Syncs the rules of each Gmail and Outlook account, `account_id`'s
    /// or, for None, every one's, with its server now, when the sync is on
    /// for its provider: as Settings → Rules or the editor of a synced rule
    /// opens, so that the user edits the newest form. Gives where the rules
    /// run for each account that synced. An account that fails is left out,
    /// and keeps its failure.
    pub async fn refresh_synced_rules(&self, account_id: Option<i64>) -> Result<Vec<ServerRules>> {
        let ctx = self.sync_ctx();
        let gmail = syncs(&ctx, Backend::Gmail).await?;
        let outlook = syncs(&ctx, Backend::Outlook).await?;
        if !gmail && !outlook {
            return Ok(Vec::new());
        }
        let configs = self
            .db
            .read(|conn| repo::accounts::list_configs(conn))
            .await?;
        let mut synced = Vec::new();
        for config in configs {
            let on = match backend(&config) {
                Some(Backend::Gmail) => gmail,
                Some(Backend::Outlook) => outlook,
                _ => false,
            };
            if account_id.is_some_and(|id| id != config.id) || !on {
                continue;
            }
            match crate::server_rules::mirror_now(&ctx, &config, None).await {
                Ok(Some(checked)) => synced.push(checked),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(account_id = config.id, %error, "rules sync failed");
                }
            }
        }
        Ok(synced)
    }

    /// The newest `limit` entries of the log of the sync of rules, newest
    /// first.
    pub async fn rule_sync_log(&self, limit: i64) -> Result<Vec<SyncLogEntry>> {
        self.db
            .read(move |conn| {
                repo::agent_activity::list_tool(conn, TOOL, limit, now_ms())?
                    .into_iter()
                    .map(|activity| {
                        let event = repo::agent_activity::note(conn, activity.id)?
                            .and_then(|note| serde_json::from_value(note).ok());
                        Ok(SyncLogEntry { activity, event })
                    })
                    .collect()
            })
            .await
    }
}

#[cfg(test)]
#[path = "pass_tests.rs"]
mod pass_tests;

#[cfg(test)]
#[path = "outlook_pass_tests.rs"]
mod outlook_pass_tests;
