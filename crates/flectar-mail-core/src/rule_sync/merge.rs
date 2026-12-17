//! What one pass of the sync decides, from the items that the server
//! lists and the rules of the account, before it writes to the server.
//! The changes to the rules, and the entries of the log, go in the same
//! transaction as the state.
//!
//! For each link, the pass compares both sides with the form they had when
//! they last agreed (a three-way compare). A side that changed gives its
//! change to the other. When both changed, the newer change wins (C1):
//! Gmail and Outlook keep no change time, so a local edit is newer when it
//! came after the last list that succeeded. The other change goes to the
//! log, with undo.
//!
//! Outlook runs its rules in order, so the pass compares the order of an
//! Outlook account's rules three ways too ([`arrange`]).

use super::state::{self, Link, Local, Origin, ReadOnly, State};
use super::{Side, SyncEvent, log};
use crate::agent_rules::{RuleChange, order};
use crate::db::repo;
use crate::error::Result;
use crate::models::{MailRule, ReadOnlyWhy, RuleAction, RuleHere, RuleHereWhy};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Gmail keeps at most this many filters.
pub(super) const MOST_FILTERS: usize = 1000;
/// Outlook keeps the place of an inbox rule as a 32-bit number, from 1.
const MOST_SEQUENCE: i64 = i32::MAX as i64;

/// What an item on the server holds of a rule after a write.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Synced {
    /// The canonical item.
    pub form: Value,
    /// The digest of the rule's synced fields.
    pub digest: String,
    pub local: Local,
}

/// A write to the server that a pass decided on.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Write {
    /// Delete this item, which is in [`State::doomed`].
    Delete(String),
    /// Change the fields of the Outlook rule `server_id` of rule `rule_id`
    /// that `fields` holds. `synced` is what it then holds of the rule, None
    /// for a move alone.
    Update {
        rule_id: i64,
        server_id: String,
        fields: Value,
        synced: Option<Synced>,
    },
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

/// The place of each item of `listed` that stays, by its index there, in
/// the order that the server runs them: by Outlook's `sequence`. A Gmail
/// filter has none, so the filters keep the order of the list.
fn run_places(listed: &[Value], doomed: &[String]) -> HashMap<usize, usize> {
    let mut running = listed
        .iter()
        .enumerate()
        .filter(|(_, item)| id_of(item).is_some_and(|id| !doomed.iter().any(|d| d == id)))
        .map(|(at, item)| {
            (
                item.get("sequence").and_then(Value::as_i64).unwrap_or(0),
                at,
            )
        })
        .collect::<Vec<_>>();
    running.sort_unstable();
    running
        .into_iter()
        .enumerate()
        .map(|(place, (_, at))| (at, place))
        .collect()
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

/// The parts of a rule that the server can't keep.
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

/// `item` as the rule `kept` was, with the parts that the server can't
/// keep, or why it can't be a rule. A Gmail filter is on, as Gmail filters
/// are.
fn version(side: &Side, item: &Value, kept: Kept) -> std::result::Result<MailRule, ReadOnlyWhy> {
    let mut rule = side.parse(item)?;
    rule.id = kept.id;
    if !side.edits_in_place() {
        if !kept.name.trim().is_empty() {
            rule.name = kept.name;
        }
        rule.stop = kept.stop;
        rule.enabled = true;
    }
    rule.actions
        .extend(kept.tabs.into_iter().map(|tab| RuleAction::ShowIn { tab }));
    Ok(rule)
}

/// A link of `rule` with item `server_id`, whose canonical form is
/// `server`, as they agree now.
fn link(
    side: &Side,
    rule: &MailRule,
    server_id: &str,
    server: Value,
    origin: Origin,
    now: i64,
) -> Link {
    Link {
        rule_id: rule.id,
        server_id: server_id.to_owned(),
        server,
        rule: side.digest(rule),
        local: side.local(rule),
        origin,
        synced_at: now,
        sequence: None,
        moving: None,
    }
}

/// What a pass does with a link, from what happened to its rule on this
/// device since the link was made.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fate {
    /// The rule was deleted, or turned off on Gmail, or an edit made it one
    /// that the server can't run: the act here wins, and the item goes.
    Goes,
    /// The rule changed here after the last list: the edit wins over a
    /// server edit, and goes to the server.
    Newer,
    /// The server's change wins, if the server changed the item.
    Server,
}

/// The Gmail pairing (M3): which new filters are linked filters that Gmail
/// gave a new id, by the indexes of `gone` and `new`. A pair is the only
/// gone filter and the only new one, else the only pair with the same
/// criteria, else the only pair with the same action. The first and the last
/// are guesses, for a gone filter that `guess` lets guess.
pub(super) fn pairs(gone: &[&Value], new: &[Value], guess: &[bool]) -> Vec<(usize, usize)> {
    if gone.len() == 1 && new.len() == 1 && guess[0] {
        return vec![(0, 0)];
    }
    let mut pairs = Vec::new();
    let mut taken_gone = HashSet::new();
    let mut taken_new = HashSet::new();
    for part in ["criteria", "action"] {
        for (g, base) in gone.iter().enumerate() {
            if taken_gone.contains(&g) || (part == "action" && !guess[g]) {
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

/// Decides one pass for account `account_id`, whose address is `email`,
/// from the items that its server, `side`, `listed` at `now`. Keeps the
/// changes to the rules and the log, but not the state, which the caller
/// keeps.
pub(super) fn plan(
    conn: &Connection,
    side: &Side,
    account_id: i64,
    email: &str,
    listed: &[Value],
    now: i64,
) -> Result<Plan> {
    let agent = side.agent();
    let read = state::read(conn, account_id, side.provider(), email)?;
    let first = read.is_none();
    let mut state = read.unwrap_or_else(|| State::new(side.provider(), email));
    // When the last list before this one succeeded: an edit here after it
    // is newer than a change on the server.
    let last_ok_at = state.last_ok_at;
    let canonical = listed
        .iter()
        .map(|item| side.canonical(item))
        .collect::<Vec<_>>();
    let index = listed
        .iter()
        .enumerate()
        .filter_map(|(at, filter)| id_of(filter).map(|id| (id.to_owned(), at)))
        .collect::<HashMap<_, _>>();
    // The app never deletes an item that the server marks read-only (2.3):
    // such an item is no longer doomed, and stays as it is.
    state.doomed.retain(|id| {
        index
            .get(id)
            .is_some_and(|at| side.locked(&listed[*at]).is_none())
    });

    let rules = repo::rules::list(conn)?;
    let by_id = rules
        .iter()
        .map(|rule| (rule.id, rule))
        .collect::<HashMap<_, _>>();
    // The rule of `link`, while it is in the account.
    let rule_of = |link: &Link| {
        by_id
            .get(&link.rule_id)
            .copied()
            .filter(|rule| rule.account_id == Some(account_id))
    };
    let updated = updated(conn, account_id)?;
    let local_changed =
        |link: &Link| rule_of(link).is_some_and(|rule| side.digest(rule) != link.rule);
    // Gmail filters can't be off; Outlook rules can. A rule that the server
    // can't run with no edit here, as when its label went, keeps its item:
    // only an act on this device takes an item away.
    let fate = |link: &Link| match rule_of(link) {
        None => Fate::Goes,
        Some(rule) if !rule.enabled && !side.edits_in_place() => Fate::Goes,
        Some(_) if !local_changed(link) => Fate::Server,
        Some(rule) if side.render(rule).is_err() => Fate::Goes,
        Some(rule) if updated.get(&rule.id).copied().unwrap_or(0) > last_ok_at => Fate::Newer,
        Some(_) => Fate::Server,
    };

    // A write cut short may have made the item it was making.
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
    // Outlook keeps the id of an edited rule.
    if !first && !side.edits_in_place() {
        let bases = gone
            .iter()
            .map(|at| &state.links[*at].server)
            .collect::<Vec<_>>();
        let new = unknown
            .iter()
            .map(|at| canonical[*at].clone())
            .collect::<Vec<_>>();
        // A pairing by count or by the action alone is a guess, which must
        // not make the pass delete or replace an unrelated filter: only a
        // link that takes Gmail's change guesses.
        let guess = gone
            .iter()
            .map(|at| fate(&state.links[*at]) == Fate::Server)
            .collect::<Vec<_>>();
        for (g, n) in pairs(&bases, &new, &guess) {
            paired.insert(gone[g], unknown[n]);
        }
    }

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
        // The canonical form leaves out the read-only marks: an item that
        // the server marked read-only goes to the read-only arm below also
        // when the rest of it is the same.
        let server_changed = server.is_some_and(|server| {
            canonical[server] != link.server || side.locked(&listed[server]).is_some()
        });
        let rule = rule_of(&link);
        let local_changed = local_changed(&link);
        let fate = fate(&link);
        // The server's version of the rule, when the server changed the
        // item.
        let theirs = match server.filter(|_| server_changed) {
            None => None,
            Some(server) => {
                let kept = rule.map_or_else(|| Kept::of_link(&link), Kept::of);
                match version(side, &listed[server], kept) {
                    Ok(theirs) => Some(theirs),
                    Err(why) => {
                        // The server's edit made the item one that rules
                        // can't express. The app never deletes or replaces
                        // such an item (2.3): it stays on the server as it
                        // is, read-only, and the link goes.
                        match (fate, rule) {
                            // The edit here gets a filter of its own.
                            (Fate::Newer, Some(rule)) => {
                                let event = SyncEvent::LocalNewer {
                                    name: rule.name.clone(),
                                };
                                log(conn, agent, account_id, now, &event, None)?;
                            }
                            (Fate::Server, Some(rule)) => {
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
                                log(conn, agent, account_id, now, &event, Some(change))?;
                            }
                            _ => {}
                        }
                        continue;
                    }
                }
            }
        };
        // What undo of a change here gives back: the server's version.
        let undo = |rule: &MailRule| {
            theirs.clone().map(|before| RuleChange::Changed {
                before,
                after: rule.clone(),
            })
        };
        let Some(rule) = rule.filter(|_| fate != Fate::Goes) else {
            // The act here wins, as the user's newest: the item goes, and
            // the server's edit goes to the log, with undo.
            let Some(server) = server else {
                continue;
            };
            match rule {
                // Deleted on this device. A rule moved to another account
                // keeps no log here.
                None => {
                    if let Some(theirs) = theirs.clone()
                        && !by_id.contains_key(&link.rule_id)
                    {
                        let event = SyncEvent::ChangedThenDeleted {
                            name: theirs.name.clone(),
                        };
                        let change = RuleChange::Deleted {
                            rule: theirs,
                            order: order(conn)?,
                        };
                        log(conn, agent, account_id, now, &event, Some(change))?;
                    }
                }
                Some(rule) if !rule.enabled => {
                    if let Some(change) = undo(rule) {
                        let event = SyncEvent::LocalNewer {
                            name: rule.name.clone(),
                        };
                        log(conn, agent, account_id, now, &event, Some(change))?;
                    }
                }
                // An edit made the rule one that the server can't run.
                Some(rule) => {
                    if let Err(why) = side.render(rule) {
                        let event = SyncEvent::Removed {
                            name: rule.name.clone(),
                            why,
                        };
                        log(conn, agent, account_id, now, &event, undo(rule))?;
                    }
                }
            }
            doom(&mut state, &listed[server]);
            continue;
        };
        let Some(server) = server else {
            if fate == Fate::Newer {
                // The edit here keeps the rule, which goes to the server
                // again.
                let event = SyncEvent::KeptHere {
                    name: rule.name.clone(),
                };
                let change = RuleChange::Created { rule: rule.clone() };
                log(conn, agent, account_id, now, &event, Some(change))?;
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
                log(conn, agent, account_id, now, &event, Some(change))?;
            }
            continue;
        };
        let server_id = id_of(&listed[server]).unwrap_or_default().to_owned();
        let Some(theirs) = theirs.clone() else {
            link.server_id = server_id;
            link.local = side.local(rule);
            if local_changed {
                pushes.push(rule.id);
            }
            kept.push(link);
            continue;
        };
        if fate == Fate::Newer {
            // The edit here wins, and the server's version goes to the log.
            let event = SyncEvent::LocalNewer {
                name: rule.name.clone(),
            };
            log(conn, agent, account_id, now, &event, undo(rule))?;
            link.server_id = server_id;
            link.server = canonical[server].clone();
            link.local = side.local(rule);
            pushes.push(rule.id);
            kept.push(link);
            continue;
        }
        // The server's change wins.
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
        log(conn, agent, account_id, now, &event, Some(change))?;
        kept.push(Link {
            sequence: link.sequence,
            moving: link.moving,
            ..self::link(
                side,
                &saved,
                &server_id,
                canonical[server].clone(),
                link.origin,
                now,
            )
        });
    }
    state.links = kept;
    // Gmail has a filter already when a rule takes it over. Outlook changes
    // each rule's own in place.
    if !side.edits_in_place() {
        hand_over(&mut state, &mut pushes, &by_id, side, now);
    }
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

    // The items that no link knows: the app's from before the sync, the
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
    // The rules that can have an item, with it. An Outlook rule that is off
    // is an item that is off.
    let syncable = account_rules
        .iter()
        .filter(|rule| rule.enabled || side.edits_in_place())
        .filter_map(|rule| Some((rule, side.render(rule).ok()?)))
        .collect::<Vec<_>>();
    // The item of each rule that can have one and has no link.
    let mut free = syncable
        .iter()
        .filter(|(rule, _)| !linked(&state, rule.id))
        .map(|(rule, item)| (rule.id, side.canonical(item), item.clone()))
        .collect::<Vec<_>>();
    let (mut from_server, mut same, mut from_device) = (0, 0, 0);
    // The new names of the Outlook rules of the one-way push.
    let mut renames = Vec::new();
    let run_places = run_places(listed, &state.doomed);
    state.read_only.clear();
    for at in unknown {
        let Some(server_id) = id_of(&listed[at]) else {
            continue;
        };
        // The canonical form leaves out the read-only marks. An item that
        // the server marks read-only never becomes one with a rule here and
        // never gives its place to one (2.3): `parse` refuses it, and it
        // goes to `read_only`.
        if side.locked(&listed[at]).is_none() {
            // An item just like one that a rule here makes: they become one.
            if let Some(found) = free.iter().position(|(_, form, _)| *form == canonical[at]) {
                let (rule_id, ..) = free.remove(found);
                let rule = by_rule(conn, rule_id)?;
                state.links.push(link(
                    side,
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
                // The one-way push made it for a rule here that can sync now,
                // also one that this pass linked: the rule's own item takes its
                // place.
                let mut from_rule = false;
                for (rule, _) in &syncable {
                    if one_way_of(conn, side, account_id, rule, &listed[at])? {
                        from_rule = true;
                        break;
                    }
                }
                if from_rule {
                    state.doomed.push(server_id.to_owned());
                    continue;
                }
            }
        }
        match side.parse(&listed[at]) {
            Ok(mut rule) => {
                let there = side.digest(&rule);
                // The one-way push named its Outlook rules with a prefix,
                // which a synced rule doesn't need.
                let renamed = made.contains(server_id) && unprefix(side, &mut rule);
                let saved = repo::rules::save(conn, &rule, now)?;
                changed = true;
                state.links.push(Link {
                    // Until Outlook has the new name, the link keeps the
                    // name there: a pass that can't write it tries again.
                    rule: there,
                    ..link(
                        side,
                        &saved,
                        server_id,
                        canonical[at].clone(),
                        Origin::Server,
                        now,
                    )
                });
                if renamed && let Ok(fields) = side.render(&saved) {
                    renames.push(Write::Update {
                        rule_id: saved.id,
                        server_id: server_id.to_owned(),
                        synced: Some(Synced {
                            form: side.canonical(&fields),
                            digest: side.digest(&saved),
                            local: side.local(&saved),
                        }),
                        fields,
                    });
                }
                from_server += 1;
                if !first {
                    let event = SyncEvent::Added {
                        name: saved.name.clone(),
                    };
                    let change = RuleChange::Created { rule: saved };
                    log(conn, agent, account_id, now, &event, Some(change))?;
                }
            }
            Err(why) => state.read_only.push(ReadOnly {
                server_id: server_id.to_owned(),
                item: listed[at].clone(),
                why,
                place: run_places.get(&at).copied().unwrap_or(at),
            }),
        }
    }

    // The rules here whose item the server must get, in order: new ones,
    // and those that changed here.
    let mut taken = state
        .links
        .iter()
        .filter(|link| !pushes.contains(&link.rule_id))
        .map(|link| link.server.clone())
        .collect::<Vec<_>>();
    let mut count = listed.len() - state.doomed.len();
    let mut creates = renames;
    for rule in &account_rules {
        let pushed = pushes.contains(&rule.id);
        let new = free.iter().any(|(id, ..)| *id == rule.id);
        if !pushed && !new {
            continue;
        }
        let Ok(item) = side.render(rule) else {
            continue;
        };
        let form = side.canonical(&item);
        if side.edits_in_place() {
            // Outlook changes the rule's own item in place.
            let server_id = state
                .links
                .iter()
                .find(|link| pushed && link.rule_id == rule.id)
                .map(|link| link.server_id.clone());
            match server_id {
                Some(server_id) => {
                    let mut fields = item;
                    // Each field replaces the one there as a whole, and
                    // exceptions that went must go there too.
                    if fields.get("exceptions").is_none() {
                        fields["exceptions"] = json!({});
                    }
                    creates.push(Write::Update {
                        rule_id: rule.id,
                        server_id,
                        fields,
                        synced: Some(Synced {
                            form,
                            digest: side.digest(rule),
                            local: side.local(rule),
                        }),
                    });
                }
                None if new => {
                    from_device += 1;
                    creates.push(Write::Create {
                        rule_id: rule.id,
                        item,
                        digest: side.digest(rule),
                        local: side.local(rule),
                        origin: Origin::App,
                    });
                }
                None => {}
            }
            continue;
        }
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
            digest: side.digest(rule),
            local: side.local(rule),
            origin: Origin::App,
        });
    }

    if side.edits_in_place() {
        changed |= arrange(
            conn,
            agent,
            account_id,
            email,
            now,
            &mut state,
            listed,
            &mut creates,
        )?;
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
            log(conn, agent, account_id, now, &event, None)?;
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
    if let Some(id) = id_of(filter) {
        doom_id(state, id);
    }
}

/// Notes that filter `id` must go from Gmail.
fn doom_id(state: &mut State, id: &str) {
    if !state.doomed.iter().any(|doomed| doomed == id) {
        state.doomed.push(id.to_owned());
    }
}

/// Gives the filter of each rule in `pushes` to the rule in `pushes` that
/// makes it now, as when two rules changed here swap their filters, or one
/// takes over the filter of another. Gmail has that filter already, and
/// keeps one filter of a kind, so a new one can't come before the old one
/// goes. The rule keeps its own filter first. A rule that takes a filter
/// needs no write, and its old filter goes. A rule whose filter goes to
/// another one gets a new filter, as a rule without a link.
fn hand_over(
    state: &mut State,
    pushes: &mut Vec<i64>,
    by_id: &HashMap<i64, &MailRule>,
    side: &Side,
    now: i64,
) {
    let forms = pushes
        .iter()
        .filter_map(|id| {
            let item = side.render(by_id.get(id)?).ok()?;
            Some((*id, side.canonical(&item)))
        })
        .collect::<HashMap<_, _>>();
    // Which link's filter each rule takes, by the index of the link.
    let mut takes = HashMap::new();
    for (at, link) in state.links.iter().enumerate() {
        if !pushes.contains(&link.rule_id) {
            continue;
        }
        let wants = |id: &i64| forms.get(id) == Some(&link.server);
        if let Some(taker) = Some(link.rule_id)
            .filter(wants)
            .or_else(|| pushes.iter().copied().find(wants))
        {
            takes.insert(taker, at);
        }
    }
    if takes.is_empty() {
        return;
    }
    let given = takes.values().copied().collect::<HashSet<_>>();
    let old = std::mem::take(&mut state.links);
    for (at, link) in old.iter().enumerate() {
        if let Some(&from) = takes.get(&link.rule_id) {
            let taken = &old[from];
            state.links.push(self::link(
                side,
                by_id[&link.rule_id],
                &taken.server_id,
                taken.server.clone(),
                link.origin,
                now,
            ));
            if !given.contains(&at) {
                doom_id(state, &link.server_id);
            }
        } else if !given.contains(&at) {
            state.links.push(link.clone());
        }
    }
    pushes
        .retain(|id| !takes.contains_key(id) && state.links.iter().any(|link| link.rule_id == *id));
}

/// What a write keeps while it makes an item for a rule, should the answer
/// get lost.
pub(super) fn pending(
    side: &Side,
    rule_id: i64,
    item: &Value,
    digest: &str,
    origin: Origin,
) -> Value {
    json!({
        "ruleId": rule_id,
        "item": side.canonical(item),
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
    match state.links.iter_mut().find(|link| link.rule_id == rule_id) {
        Some(link) => {
            // The filter it replaced goes, unless Gmail changed it since:
            // then it is a filter that no link knows.
            let old = std::mem::replace(&mut link.server_id, found);
            let was = std::mem::replace(&mut link.server, item.clone());
            link.rule = digest.to_owned();
            link.synced_at = now;
            if listed
                .iter()
                .zip(canonical)
                .any(|(filter, form)| id_of(filter) == Some(old.as_str()) && *form == was)
            {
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
            sequence: None,
            moving: None,
        }),
    }
}

/// Whether `item`, which the one-way push made, comes from `rule`, a rule of
/// account `account_id` that can sync now.
fn one_way_of(
    conn: &Connection,
    side: &Side,
    account_id: i64,
    rule: &MailRule,
    item: &Value,
) -> Result<bool> {
    if !side.edits_in_place() {
        let work = crate::server_rules::gmail::work(item);
        return Ok(crate::server_rules::gmail::one_way(conn, account_id, rule)?
            .iter()
            .any(|made| crate::server_rules::gmail::work(made) == work));
    }
    // The push made one inbox rule for each whole address of the rule, with
    // the rule's name, and a number after a name that another one had.
    let Some(name) = item["displayName"].as_str() else {
        return Ok(false);
    };
    let base = crate::server_rules::outlook::name(&rule.name);
    let numbered = |rest: &str| {
        rest.strip_prefix(" (")
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|count| count.parse::<u32>().is_ok())
    };
    if name != base && !name.strip_prefix(&base).is_some_and(numbered) {
        return Ok(false);
    }
    let Some(conditions) = item["conditions"].as_object() else {
        return Ok(false);
    };
    let tested = conditions.iter().find_map(|(predicate, values)| {
        let field = match predicate.as_str() {
            "fromAddresses" => crate::models::RuleField::From,
            "sentToAddresses" => crate::models::RuleField::ToOrCc,
            _ => return None,
        };
        let address = values.pointer("/0/emailAddress/address")?.as_str()?;
        Some((field, address))
    });
    let Some((field, address)) = tested.filter(|_| conditions.len() == 1) else {
        return Ok(false);
    };
    Ok(rule.conditions.iter().any(|condition| {
        condition.field == field
            && condition.op == crate::models::RuleOp::Is
            && !condition.negate
            && condition.value.trim().eq_ignore_ascii_case(address)
    }))
}

/// Takes the prefix of the one-way push off the name of `rule`, which came
/// from an Outlook rule of the push. False when there is none, as on Gmail.
fn unprefix(side: &Side, rule: &mut MailRule) -> bool {
    if !side.edits_in_place() {
        return false;
    }
    let prefix = crate::server_rules::outlook::PREFIX.trim_end();
    match rule.name.strip_prefix(prefix).map(str::trim) {
        Some(name) if !name.is_empty() => {
            rule.name = name.to_owned();
            true
        }
        _ => false,
    }
}

/// A place in the order in which Outlook runs its rules.
enum Slot {
    /// An item that the app doesn't move, with its `sequence`, at its index
    /// in the list.
    Fixed(i64, usize),
    /// The place of a synced rule, which takes the `sequence` of the item
    /// that was there, if any.
    Rule(i64, Option<i64>),
}

/// The `sequence` of each rule of `slots`, that of its place where the
/// order of `slots` lets, or the index of the item that the app can't move
/// and is in the way. Outlook numbers its rules from 1.
fn sequences(slots: &[Slot]) -> std::result::Result<HashMap<i64, i64>, usize> {
    let mut sequences = HashMap::new();
    let mut prev = 0;
    for (at, slot) in slots.iter().enumerate() {
        let (id, there) = match slot {
            Slot::Fixed(sequence, _) => {
                prev = prev.max(*sequence);
                continue;
            }
            Slot::Rule(id, there) => (*id, *there),
        };
        // The rules that must come after this one and before the next item
        // that stays where it is.
        let mut after = 0;
        let mut next = None;
        for slot in &slots[at + 1..] {
            match slot {
                Slot::Fixed(sequence, index) => {
                    next = Some((*sequence, *index));
                    break;
                }
                Slot::Rule(..) => after += 1,
            }
        }
        let fits = |sequence: i64| {
            sequence > prev
                && sequence + after <= MOST_SEQUENCE
                && next.is_none_or(|(limit, _)| sequence + after < limit)
        };
        let sequence = match there {
            Some(there) if fits(there) => there,
            _ if fits(prev + 1) => prev + 1,
            _ => return Err(next.map_or(at, |(_, index)| index)),
        };
        sequences.insert(id, sequence);
        prev = sequence;
    }
    Ok(sequences)
}

/// `global`, the order of all rules, with the rules of `group` in the
/// order of `wanted` in the places that they have now.
fn rearranged(global: &[i64], group: &HashSet<i64>, wanted: &[i64]) -> Vec<i64> {
    let mut wanted = wanted.iter().copied();
    global
        .iter()
        .map(|id| {
            if group.contains(id) {
                wanted.next().unwrap_or(*id)
            } else {
                *id
            }
        })
        .collect()
}

/// The order of Outlook account `account_id`'s rules (3.6). Outlook runs
/// its rules by their `sequence`. The account's synced rules run in their
/// order here, in the places that they have among the items that the app
/// doesn't move, such as read-only rules, which keep their `sequence`.
///
/// The order is compared three ways, with the `sequence` of each link when
/// the two sides last agreed. A rule without one, as one that the pass just
/// took from Outlook, first takes its place here from Outlook. A move here
/// goes to Outlook as new `sequence` values of the synced rules alone, added
/// to `writes`, and new rules get theirs. Until Outlook has the new place of
/// a rule, its link keeps that place, and the compare uses it, so a pass that
/// stops part way doesn't change the plan. A move on Outlook moves the rules
/// here, inside the places that they have now. When both moved, the move
/// here wins, and the log keeps Outlook's order, with undo. A move here that
/// needs a read-only rule to move goes back to Outlook's order, with a log
/// entry: the next pass then has nothing to move. A rule whose new Outlook
/// rule Outlook refused goes after all the others, and moves no other rule,
/// until Outlook takes it. Gives whether the rules here changed.
#[allow(clippy::too_many_arguments)]
fn arrange(
    conn: &Connection,
    agent: &str,
    account_id: i64,
    email: &str,
    now: i64,
    state: &mut State,
    listed: &[Value],
    writes: &mut Vec<Write>,
) -> Result<bool> {
    let index = listed
        .iter()
        .enumerate()
        .filter_map(|(at, item)| Some((id_of(item)?, at)))
        .collect::<HashMap<_, _>>();
    // The synced rule of each item, with the places that its link keeps.
    let rule_at = state
        .links
        .iter()
        .filter_map(|link| {
            let at = *index.get(link.server_id.as_str())?;
            Some((at, (link.rule_id, link.sequence, link.moving)))
        })
        .collect::<HashMap<_, _>>();
    // Where Outlook has each item.
    let real = |at: usize| {
        listed[at]
            .get("sequence")
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    // Where each item is for the compare: the new place of a move that is
    // not done yet, while Outlook still has the rule where it was.
    let spot = |at: usize| match rule_at.get(&at) {
        Some(&(_, Some(was), Some(to))) if was == real(at) => to,
        _ => real(at),
    };
    // The items that stay, in the order that Outlook runs them.
    let mut running = listed
        .iter()
        .enumerate()
        .filter(|(_, item)| id_of(item).is_some_and(|id| !state.doomed.iter().any(|d| d == id)))
        .map(|(at, _)| at)
        .collect::<Vec<_>>();
    running.sort_by_key(|at| (spot(*at), *at));
    let current = rule_at
        .iter()
        .map(|(at, (id, ..))| (*id, spot(*at)))
        .collect::<HashMap<_, _>>();
    let there = rule_at
        .iter()
        .map(|(at, (id, ..))| (*id, real(*at)))
        .collect::<HashMap<_, _>>();
    let server_order = running
        .iter()
        .filter_map(|at| rule_at.get(at).map(|(id, ..)| *id))
        .collect::<Vec<_>>();
    // The place of each rule when the two sides last agreed, if they did.
    let base = rule_at
        .values()
        .filter_map(|(id, sequence, moving)| Some((*id, moving.or(*sequence)?)))
        .collect::<HashMap<_, _>>();
    let agreed = base.keys().copied().collect::<HashSet<_>>();
    let mut base_order = server_order
        .iter()
        .copied()
        .filter(|id| agreed.contains(id))
        .collect::<Vec<_>>();
    // Stable, so that a tie keeps Outlook's order.
    base_order.sort_by_key(|id| base[id]);
    let base_order = rearranged(&server_order, &agreed, &base_order);
    let synced = current.keys().copied().collect::<HashSet<_>>();
    let mut global = order(conn)?;
    let mut changed = false;
    // The rules without an agreed place go where Outlook runs them, and the
    // others keep their order here.
    let agreed_here = global
        .iter()
        .copied()
        .filter(|id| agreed.contains(id))
        .collect::<Vec<_>>();
    let placed = rearranged(
        &global,
        &synced,
        &rearranged(&server_order, &agreed, &agreed_here),
    );
    if placed != global {
        repo::rules::reorder(conn, &placed)?;
        changed = true;
        global = placed;
    }
    let creates = writes
        .iter()
        .filter_map(|write| match write {
            Write::Create { rule_id, .. } => Some(*rule_id),
            _ => None,
        })
        .collect::<HashSet<_>>();
    state.refused.retain(|id| creates.contains(id));
    let new = creates
        .into_iter()
        .filter(|id| !state.refused.contains(id))
        .collect::<HashSet<_>>();
    let local_order = global
        .iter()
        .copied()
        .filter(|id| synced.contains(id))
        .collect::<Vec<_>>();
    let new_order = global
        .iter()
        .copied()
        .filter(|id| new.contains(id))
        .collect::<Vec<_>>();
    let group = synced.union(&new).copied().collect::<HashSet<_>>();
    // Outlook's order, with the new rules at the end.
    let outlook_order = server_order
        .iter()
        .chain(&new_order)
        .copied()
        .collect::<Vec<_>>();
    let wanted = global
        .iter()
        .copied()
        .filter(|id| group.contains(id))
        .collect::<Vec<_>>();
    let server_moved = server_order != base_order;
    let local_moved = local_order != base_order && local_order != server_order;
    // After all the items: the place of a rule that has none yet.
    let last = running.iter().map(|at| spot(*at)).max().unwrap_or(0);

    let mut refused = None;
    if local_moved || (!server_moved && wanted != outlook_order) {
        let mut fill = wanted.iter().copied();
        let mut slots = running
            .iter()
            .map(|at| match rule_at.get(at) {
                Some(_) => Slot::Rule(fill.next().unwrap_or_default(), Some(spot(*at))),
                None => Slot::Fixed(real(*at), *at),
            })
            .collect::<Vec<_>>();
        slots.extend(fill.map(|id| Slot::Rule(id, None)));
        match sequences(&slots) {
            Ok(sequences) => {
                if local_moved && server_moved {
                    let before = rearranged(&global, &group, &outlook_order);
                    let change = RuleChange::Reordered {
                        before,
                        after: global.clone(),
                    };
                    let event = SyncEvent::OrderLocalNewer {
                        email: email.to_owned(),
                    };
                    log(conn, agent, account_id, now, &event, Some(change))?;
                }
                place(state, writes, &there, &sequences, last);
                return Ok(changed);
            }
            Err(at) => refused = Some(at),
        }
    }

    // Outlook's order holds.
    place(state, writes, &there, &current, last);
    let after = rearranged(&global, &group, &outlook_order);
    if after != global {
        repo::rules::reorder(conn, &after)?;
        changed = true;
        let (event, change) = match refused {
            Some(at) => {
                let name = listed[at]["displayName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                // Undo would only bring back the move that Outlook can't run.
                (SyncEvent::MoveRefused { name }, None)
            }
            None => (
                SyncEvent::Reordered {
                    email: email.to_owned(),
                },
                Some(RuleChange::Reordered {
                    before: global,
                    after,
                }),
            ),
        };
        log(conn, agent, account_id, now, &event, change)?;
    }
    Ok(changed)
}

/// Gives each rule the `sequence` of `sequences`: a new rule in its item,
/// or a place after `last` and the others when it has none there, and a
/// synced rule, which Outlook has at `there`, as a change in `writes` when
/// it must move. The link of a rule keeps what Outlook has now, and the move
/// until it is done.
fn place(
    state: &mut State,
    writes: &mut Vec<Write>,
    there: &HashMap<i64, i64>,
    sequences: &HashMap<i64, i64>,
    last: i64,
) {
    let mut last = sequences.values().copied().fold(last, i64::max);
    for write in writes.iter_mut() {
        if let Write::Create { rule_id, item, .. } = write {
            let sequence = sequences.get(rule_id).copied().unwrap_or_else(|| {
                last += 1;
                last
            });
            item["sequence"] = json!(sequence);
        }
    }
    let mut moves = Vec::new();
    for link in &mut state.links {
        let (Some(&now), Some(&wanted)) = (there.get(&link.rule_id), sequences.get(&link.rule_id))
        else {
            continue;
        };
        link.sequence = Some(now);
        link.moving = (now != wanted).then_some(wanted);
        if now == wanted {
            continue;
        }
        let update = writes.iter_mut().find_map(|write| match write {
            Write::Update {
                rule_id, fields, ..
            } if *rule_id == link.rule_id => Some(fields),
            _ => None,
        });
        match update {
            Some(fields) => fields["sequence"] = json!(wanted),
            None => moves.push(Write::Update {
                rule_id: link.rule_id,
                server_id: link.server_id.clone(),
                fields: json!({ "sequence": wanted }),
                synced: None,
            }),
        }
    }
    writes.extend(moves);
}
