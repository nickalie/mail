//! What one pass of the sync with Gmail decides, from the filters that
//! Gmail lists and the rules of the account, before it writes to Gmail.
//! The changes to the rules, and the entries of the log, go in the same
//! transaction as the state.
//!
//! For each link, the pass compares both sides with the form they had when
//! they last agreed (a three-way compare). A side that changed gives its
//! change to the other. When both changed, the newer change wins (C1):
//! Gmail keeps no change time, so a local edit is newer when it came after
//! the last list that succeeded. The other change goes to the log, with
//! undo.

use super::gmail::{self, Context};
use super::state::{self, Link, Local, Origin, ReadOnly, State, SyncProvider};
use super::{SyncEvent, log};
use crate::agent_rules::{RuleChange, order};
use crate::db::repo;
use crate::error::Result;
use crate::models::{MailRule, ReadOnlyWhy, RuleAction, RuleHere, RuleHereWhy};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Gmail keeps at most this many filters.
pub(super) const MOST_FILTERS: usize = 1000;

/// A write to Gmail that a pass decided on.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Write {
    /// Delete this filter, which is in [`State::doomed`].
    Delete(String),
    /// Make `item` for rule `rule_id`. When the rule has a link, the new
    /// filter replaces the linked one, which goes once the new one is there.
    Create {
        rule_id: i64,
        item: Value,
        digest: String,
        /// What stays on this device of the rule, which its link keeps.
        local: Local,
        origin: Origin,
    },
}

/// What a pass decided.
#[derive(Debug)]
pub(super) struct Plan {
    pub state: State,
    /// Deletes first, so that a filter just like a deleted one can come.
    pub writes: Vec<Write>,
    /// Rules that stay on this device for a reason that the pass found.
    pub here: Vec<RuleHere>,
    /// Whether the pass changed the rules on this device.
    pub changed: bool,
    /// Whether this was the first pass of the account.
    pub first: bool,
}

/// The id of `filter`, as Gmail gives it.
pub(super) fn id_of(filter: &Value) -> Option<&str> {
    filter.get("id").and_then(Value::as_str)
}

/// When each rule of account `account_id` last changed on this device.
fn updated(conn: &Connection, account_id: i64) -> Result<HashMap<i64, i64>> {
    let mut statement =
        conn.prepare("SELECT id, updated_at FROM mail_rules WHERE account_id = ?1")?;
    let rows = statement
        .query_map(params![account_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The parts of a rule that Gmail can't keep.
struct Kept {
    id: i64,
    name: String,
    tabs: Vec<String>,
    stop: bool,
}

impl Kept {
    fn of(rule: &MailRule) -> Self {
        Self {
            id: rule.id,
            name: rule.name.clone(),
            tabs: super::tabs(rule),
            stop: rule.stop,
        }
    }

    /// What `link` kept of its rule, which is gone.
    fn of_link(link: &Link) -> Self {
        Self {
            id: link.rule_id,
            name: link.local.name.clone().unwrap_or_default(),
            tabs: link.local.tabs.clone(),
            stop: link.local.stop.unwrap_or(false),
        }
    }
}

/// `filter` as the rule `kept` was, with the parts that Gmail can't keep, or
/// why it can't be a rule. It is on, as Gmail filters are.
fn version(
    filter: &Value,
    context: &Context,
    kept: Kept,
) -> std::result::Result<MailRule, ReadOnlyWhy> {
    let mut rule = gmail::parse(filter, context)?;
    rule.id = kept.id;
    if !kept.name.trim().is_empty() {
        rule.name = kept.name;
    }
    rule.stop = kept.stop;
    rule.enabled = true;
    rule.actions
        .extend(kept.tabs.into_iter().map(|tab| RuleAction::ShowIn { tab }));
    Ok(rule)
}

/// A link of `rule` with `filter`, as they agree now.
fn link(rule: &MailRule, server_id: &str, server: Value, origin: Origin, now: i64) -> Link {
    Link {
        rule_id: rule.id,
        server_id: server_id.to_owned(),
        server,
        rule: gmail::digest(rule),
        local: gmail::local(rule),
        origin,
        synced_at: now,
    }
}

/// The Gmail pairing (M3): which new filters are linked filters that Gmail
/// gave a new id, by the indexes of `gone` and `new`. A pair is the only
/// gone filter and the only new one, when `by_count`, else the only pair
/// with the same criteria, else the only pair with the same action.
pub(super) fn pairs(gone: &[&Value], new: &[Value], by_count: bool) -> Vec<(usize, usize)> {
    if by_count && gone.len() == 1 && new.len() == 1 {
        return vec![(0, 0)];
    }
    let mut pairs = Vec::new();
    let mut taken_gone = HashSet::new();
    let mut taken_new = HashSet::new();
    for part in ["criteria", "action"] {
        for (g, base) in gone.iter().enumerate() {
            if taken_gone.contains(&g) {
                continue;
            }
            let same = |a: &Value, b: &Value| a.get(part) == b.get(part);
            let matches = new
                .iter()
                .enumerate()
                .filter(|(n, item)| !taken_new.contains(n) && same(base, item))
                .map(|(n, _)| n)
                .collect::<Vec<_>>();
            let [n] = matches.as_slice() else {
                continue;
            };
            let rivals = gone
                .iter()
                .enumerate()
                .filter(|(other, other_base)| {
                    !taken_gone.contains(other) && same(other_base, &new[*n])
                })
                .count();
            if rivals == 1 {
                pairs.push((g, *n));
                taken_gone.insert(g);
                taken_new.insert(*n);
            }
        }
    }
    pairs
}

/// Decides one pass for Gmail account `account_id`, whose address is
/// `email`, from the filters that Gmail `listed` at `now`. Keeps the changes
/// to the rules and the log, but not the state, which the caller keeps.
pub(super) fn plan(
    conn: &Connection,
    account_id: i64,
    email: &str,
    listed: &[Value],
    now: i64,
) -> Result<Plan> {
    let context = Context::load(conn, account_id)?;
    let read = state::read(conn, account_id, SyncProvider::Gmail, email)?;
    let first = read.is_none();
    let mut state = read.unwrap_or_else(|| State::new(SyncProvider::Gmail, email));
    // The newest time that the device saw the server without a change.
    let last_ok_at = state.last_ok_at;
    let canonical = listed.iter().map(gmail::canonical).collect::<Vec<_>>();
    let index = listed
        .iter()
        .enumerate()
        .filter_map(|(at, filter)| id_of(filter).map(|id| (id.to_owned(), at)))
        .collect::<HashMap<_, _>>();
    state.doomed.retain(|id| index.contains_key(id));

    let rules = repo::rules::list(conn)?;
    let by_id = rules
        .iter()
        .map(|rule| (rule.id, rule))
        .collect::<HashMap<_, _>>();
    let synced = |link: &Link| {
        by_id
            .get(&link.rule_id)
            .is_some_and(|rule| rule.account_id == Some(account_id))
    };

    // A write cut short may have made the filter it was making.
    if let Some(pending) = state.pending.take() {
        adopt(&mut state, &pending, listed, &canonical, now);
    }

    // The pairing of filters that came back with a new id. A filter that
    // was read-only before didn't come.
    let known = state
        .links
        .iter()
        .map(|link| link.server_id.clone())
        .chain(state.doomed.iter().cloned())
        .chain(state.read_only.iter().map(|item| item.server_id.clone()))
        .collect::<HashSet<_>>();
    let unknown = listed
        .iter()
        .enumerate()
        .filter(|(_, filter)| id_of(filter).is_some_and(|id| !known.contains(id)))
        .map(|(at, _)| at)
        .collect::<Vec<_>>();
    let gone = state
        .links
        .iter()
        .enumerate()
        .filter(|(_, link)| !index.contains_key(&link.server_id))
        .map(|(at, _)| at)
        .collect::<Vec<_>>();
    let mut paired = HashMap::new();
    if !first {
        let bases = gone
            .iter()
            .map(|at| &state.links[*at].server)
            .collect::<Vec<_>>();
        let new = unknown
            .iter()
            .map(|at| canonical[*at].clone())
            .collect::<Vec<_>>();
        // A pairing by count is safe only when the pass keeps the link: its
        // rule is in the account, on, and Gmail can run it. Otherwise the
        // pass deletes the paired filter, which can be an unrelated one, so
        // such a link pairs only by the same criteria or action.
        let keeps = |link: &Link| {
            by_id.get(&link.rule_id).is_some_and(|rule| {
                rule.account_id == Some(account_id)
                    && rule.enabled
                    && gmail::render(rule, &context).is_ok()
            })
        };
        let by_count = gone.iter().all(|at| keeps(&state.links[*at]));
        for (g, n) in pairs(&bases, &new, by_count) {
            paired.insert(gone[g], unknown[n]);
        }
    }

    let updated = updated(conn, account_id)?;
    let mut here = Vec::new();
    let mut changed = false;
    let mut kept = Vec::new();
    // Rules whose filter must be made again, after the links.
    let mut pushes = Vec::new();

    for (at, mut link) in std::mem::take(&mut state.links).into_iter().enumerate() {
        let server = index
            .get(&link.server_id)
            .copied()
            .or_else(|| paired.get(&at).copied());
        let server_changed = server.is_some_and(|server| canonical[server] != link.server);
        let rule = by_id.get(&link.rule_id).copied().filter(|_| synced(&link));
        let local_changed = rule.is_some_and(|rule| gmail::digest(rule) != link.rule);
        let newer_here =
            rule.is_some_and(|rule| updated.get(&rule.id).copied().unwrap_or(0) > last_ok_at);
        // Gmail's version of the rule, when Gmail changed the filter.
        let theirs = match server.filter(|_| server_changed) {
            None => None,
            Some(server) => {
                let kept = rule.map_or_else(|| Kept::of_link(&link), Kept::of);
                match version(&listed[server], &context, kept) {
                    Ok(theirs) => Some(theirs),
                    Err(why) => {
                        // Gmail's edit made the filter one that rules can't
                        // express. The app never deletes or replaces such a
                        // filter (2.3): it stays on Gmail as it is, read-only,
                        // and the link goes.
                        let synced = rule
                            .filter(|rule| rule.enabled && gmail::render(rule, &context).is_ok());
                        if let Some(rule) = synced {
                            if local_changed && newer_here {
                                // The edit here gets a filter of its own.
                                let event = SyncEvent::LocalNewer {
                                    name: rule.name.clone(),
                                };
                                log(conn, account_id, now, &event, None)?;
                            } else {
                                let change = RuleChange::Deleted {
                                    rule: rule.clone(),
                                    order: order(conn)?,
                                };
                                repo::rules::delete(conn, rule.id)?;
                                changed = true;
                                let event = SyncEvent::NowReadOnly {
                                    name: rule.name.clone(),
                                    why,
                                };
                                log(conn, account_id, now, &event, Some(change))?;
                            }
                        }
                        continue;
                    }
                }
            }
        };
        // What undo of a change here gives back: Gmail's version.
        let undo = |rule: &MailRule| {
            theirs.clone().map(|before| RuleChange::Changed {
                before,
                after: rule.clone(),
            })
        };
        let Some(rule) = rule else {
            // Deleted on this device, or moved to another account.
            if let Some(server) = server {
                if let Some(theirs) = theirs.clone()
                    && !by_id.contains_key(&link.rule_id)
                {
                    // The delete wins, as the user's newest act here.
                    let event = SyncEvent::ChangedThenDeleted {
                        name: theirs.name.clone(),
                    };
                    let change = RuleChange::Deleted {
                        rule: theirs,
                        order: order(conn)?,
                    };
                    log(conn, account_id, now, &event, Some(change))?;
                }
                doom(&mut state, &listed[server]);
            }
            continue;
        };
        if !rule.enabled {
            // Gmail filters can't be off. The turn-off wins, as the user's
            // newest act here.
            if let Some(server) = server {
                if let Some(change) = undo(rule) {
                    let event = SyncEvent::LocalNewer {
                        name: rule.name.clone(),
                    };
                    log(conn, account_id, now, &event, Some(change))?;
                }
                doom(&mut state, &listed[server]);
            }
            continue;
        }
        if let Err(why) = gmail::render(rule, &context) {
            // An edit made the rule one that Gmail can't run.
            if let Some(server) = server {
                doom(&mut state, &listed[server]);
                let event = SyncEvent::Removed {
                    name: rule.name.clone(),
                    why,
                };
                log(conn, account_id, now, &event, undo(rule))?;
            }
            continue;
        }
        let Some(server) = server else {
            if local_changed && newer_here {
                // The edit here keeps the rule, which goes to Gmail again.
                let event = SyncEvent::KeptHere {
                    name: rule.name.clone(),
                };
                let change = RuleChange::Created { rule: rule.clone() };
                log(conn, account_id, now, &event, Some(change))?;
            } else {
                let change = RuleChange::Deleted {
                    rule: rule.clone(),
                    order: order(conn)?,
                };
                repo::rules::delete(conn, rule.id)?;
                changed = true;
                let event = SyncEvent::Deleted {
                    name: rule.name.clone(),
                };
                log(conn, account_id, now, &event, Some(change))?;
            }
            continue;
        };
        let server_id = id_of(&listed[server]).unwrap_or_default().to_owned();
        let Some(theirs) = theirs.clone() else {
            link.server_id = server_id;
            link.local = gmail::local(rule);
            if local_changed {
                pushes.push(rule.id);
            }
            kept.push(link);
            continue;
        };
        if local_changed && newer_here {
            // The edit here wins, and Gmail's version goes to the log.
            let event = SyncEvent::LocalNewer {
                name: rule.name.clone(),
            };
            log(conn, account_id, now, &event, undo(rule))?;
            link.server_id = server_id;
            link.server = canonical[server].clone();
            link.local = gmail::local(rule);
            pushes.push(rule.id);
            kept.push(link);
            continue;
        }
        // Gmail's change wins.
        let saved = repo::rules::save(conn, &theirs, now)?;
        changed = true;
        let event = if local_changed {
            SyncEvent::ServerNewer {
                name: saved.name.clone(),
            }
        } else {
            SyncEvent::Changed {
                name: saved.name.clone(),
            }
        };
        let change = RuleChange::Changed {
            before: rule.clone(),
            after: saved.clone(),
        };
        log(conn, account_id, now, &event, Some(change))?;
        kept.push(self::link(
            &saved,
            &server_id,
            canonical[server].clone(),
            link.origin,
            now,
        ));
    }
    state.links = kept;
    let claimed = state
        .links
        .iter()
        .map(|link| link.server_id.clone())
        .chain(state.doomed.iter().cloned())
        .collect::<HashSet<_>>();
    let unknown = listed
        .iter()
        .enumerate()
        .filter(|(_, filter)| id_of(filter).is_some_and(|id| !claimed.contains(id)))
        .map(|(at, _)| at)
        .collect::<Vec<_>>();

    // The filters that no link knows: the app's from before the sync, the
    // user's, and those that rules can't express.
    let made = if first {
        repo::server_rules::mirror(conn, account_id)?
            .made()
            .cloned()
            .collect::<HashSet<_>>()
    } else {
        HashSet::new()
    };
    let account_rules = repo::rules::list(conn)?
        .into_iter()
        .filter(|rule| rule.account_id == Some(account_id))
        .collect::<Vec<_>>();
    let linked = |state: &State, id: i64| state.links.iter().any(|link| link.rule_id == id);
    // The filter of each rule that can have one and has no link.
    let mut free = Vec::new();
    for rule in &account_rules {
        if rule.enabled
            && !linked(&state, rule.id)
            && let Ok(item) = gmail::render(rule, &context)
        {
            free.push((rule.id, gmail::canonical(&item), item));
        }
    }
    let (mut from_server, mut same, mut from_device) = (0, 0, 0);
    state.read_only.clear();
    for at in unknown {
        let Some(server_id) = id_of(&listed[at]) else {
            continue;
        };
        // A filter just like one that a rule here makes: they become one.
        if let Some(found) = free.iter().position(|(_, form, _)| *form == canonical[at]) {
            let (rule_id, ..) = free.remove(found);
            let rule = by_rule(conn, rule_id)?;
            state.links.push(link(
                &rule,
                server_id,
                canonical[at].clone(),
                Origin::Merged,
                now,
            ));
            same += 1;
            continue;
        }
        if made.contains(server_id) {
            // The one-way push made it for a rule here that can sync now:
            // the rule's own filter takes its place.
            let work = crate::server_rules::gmail::work(&listed[at]);
            let mut from_rule = false;
            for (rule_id, ..) in &free {
                let rule = by_rule(conn, *rule_id)?;
                if crate::server_rules::gmail::one_way(conn, account_id, &rule)?
                    .iter()
                    .any(|item| crate::server_rules::gmail::work(item) == work)
                {
                    from_rule = true;
                    break;
                }
            }
            if from_rule {
                state.doomed.push(server_id.to_owned());
                continue;
            }
        }
        match gmail::parse(&listed[at], &context) {
            Ok(rule) => {
                let saved = repo::rules::save(conn, &rule, now)?;
                changed = true;
                state.links.push(link(
                    &saved,
                    server_id,
                    canonical[at].clone(),
                    Origin::Server,
                    now,
                ));
                from_server += 1;
                if !first {
                    let event = SyncEvent::Added {
                        name: saved.name.clone(),
                    };
                    let change = RuleChange::Created { rule: saved };
                    log(conn, account_id, now, &event, Some(change))?;
                }
            }
            Err(why) => state.read_only.push(ReadOnly {
                server_id: server_id.to_owned(),
                item: listed[at].clone(),
                why,
                place: at,
            }),
        }
    }

    // The rules here whose filter Gmail must get, in order: new ones, and
    // those that changed here.
    let mut taken = state
        .links
        .iter()
        .filter(|link| !pushes.contains(&link.rule_id))
        .map(|link| link.server.clone())
        .collect::<Vec<_>>();
    let mut count = listed.len() - state.doomed.len();
    let mut creates = Vec::new();
    for rule in &account_rules {
        let pushed = pushes.contains(&rule.id);
        let new = free.iter().any(|(id, ..)| *id == rule.id);
        if !pushed && !new {
            continue;
        }
        let Ok(item) = gmail::render(rule, &context) else {
            continue;
        };
        let form = gmail::canonical(&item);
        // Gmail keeps one filter of a kind.
        if taken.contains(&form) {
            here.push(RuleHere {
                rule_id: rule.id,
                why: RuleHereWhy::Twin,
            });
            if pushed && let Some(at) = state.links.iter().position(|l| l.rule_id == rule.id) {
                let link = state.links.remove(at);
                if !state.doomed.contains(&link.server_id) {
                    state.doomed.push(link.server_id);
                }
            }
            continue;
        }
        if new {
            if count >= MOST_FILTERS {
                here.push(RuleHere {
                    rule_id: rule.id,
                    why: RuleHereWhy::Limit,
                });
                continue;
            }
            count += 1;
            from_device += 1;
        }
        taken.push(form);
        creates.push(Write::Create {
            rule_id: rule.id,
            item,
            digest: gmail::digest(rule),
            local: gmail::local(rule),
            origin: Origin::App,
        });
    }

    if first {
        // The app's filters from before are the sync's now.
        let mut mirror = repo::server_rules::mirror(conn, account_id)?;
        mirror.ids.clear();
        mirror.shared.clear();
        mirror.wanted = None;
        mirror.kept = None;
        mirror.writing = false;
        mirror.pending = None;
        repo::server_rules::set_mirror(conn, account_id, &mirror)?;
        let total = from_server + same + from_device;
        if total > 0 {
            let event = SyncEvent::Merged {
                email: email.to_owned(),
                from_server,
                from_device,
                same,
            };
            log(conn, account_id, now, &event, None)?;
        }
    }

    state.last_ok_at = now;
    let writes = state
        .doomed
        .iter()
        .cloned()
        .map(Write::Delete)
        .chain(creates)
        .collect();
    Ok(Plan {
        state,
        writes,
        here,
        changed,
        first,
    })
}

/// Rule `id`, which is there.
fn by_rule(conn: &Connection, id: i64) -> Result<MailRule> {
    repo::rules::get(conn, id)?
        .ok_or_else(|| crate::error::CoreError::NotFound(format!("rule {id}")))
}

/// Notes that `filter` must go from Gmail.
fn doom(state: &mut State, filter: &Value) {
    if let Some(id) = id_of(filter)
        && !state.doomed.iter().any(|doomed| doomed == id)
    {
        state.doomed.push(id.to_owned());
    }
}

/// What a write keeps while it makes a filter for a rule, should the answer
/// get lost.
pub(super) fn pending(rule_id: i64, item: &Value, digest: &str, origin: Origin) -> Value {
    json!({
        "ruleId": rule_id,
        "item": gmail::canonical(item),
        "rule": digest,
        "origin": origin,
    })
}

/// Links the filter that `pending` tells of to its rule, if Gmail `listed`
/// it and no link knows it: a write made it, and lost the answer.
fn adopt(state: &mut State, pending: &Value, listed: &[Value], canonical: &[Value], now: i64) {
    let (Some(rule_id), Some(item), Some(digest)) = (
        pending.get("ruleId").and_then(Value::as_i64),
        pending.get("item"),
        pending.get("rule").and_then(Value::as_str),
    ) else {
        return;
    };
    let origin = pending
        .get("origin")
        .and_then(|origin| serde_json::from_value(origin.clone()).ok())
        .unwrap_or(Origin::App);
    let known = |id: &str| {
        state.links.iter().any(|link| link.server_id == id)
            || state.doomed.iter().any(|doomed| doomed == id)
    };
    let Some(found) = listed
        .iter()
        .zip(canonical)
        .find(|(filter, form)| *form == item && id_of(filter).is_some_and(|id| !known(id)))
        .and_then(|(filter, _)| id_of(filter))
        .map(str::to_owned)
    else {
        return;
    };
    let listed_ids = listed.iter().filter_map(id_of).collect::<Vec<_>>();
    match state.links.iter_mut().find(|link| link.rule_id == rule_id) {
        Some(link) => {
            // The filter it replaced goes.
            let old = std::mem::replace(&mut link.server_id, found);
            link.server = item.clone();
            link.rule = digest.to_owned();
            link.synced_at = now;
            if listed_ids.contains(&old.as_str()) {
                state.doomed.push(old);
            }
        }
        None => state.links.push(Link {
            rule_id,
            server_id: found,
            server: item.clone(),
            rule: digest.to_owned(),
            local: Default::default(),
            origin,
            synced_at: now,
        }),
    }
}
