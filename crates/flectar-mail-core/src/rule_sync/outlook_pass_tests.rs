//! The pass of the sync with Outlook (checks O1 to O9 of the design),
//! against a Microsoft Graph stand-in that keeps its inbox rules in memory.

use super::*;
use crate::accounts::credentials::DevelopmentFileCredentialStore;
use crate::auto_replies::tests::{Request, server};
use crate::config::Paths;
use crate::db::repo::server_rules::Mirror;
use crate::models::{RuleCondition, RuleField, RuleOp};
use serde_json::json;
use state::Origin;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How the stand-in answers: as Graph does.
const WORKS: u8 = 0;
/// It refuses the token, as without the permissions.
const REFUSES_TOKEN: u8 = 1;
/// It answers each request with 429, as when the app asks too often.
const BUSY: u8 = 2;

const RULES: &str = "/v1.0/me/mailFolders/inbox/messageRules";

/// A Graph stand-in.
struct Outlook {
    origin: String,
    rules: Arc<Mutex<Vec<Value>>>,
    requests: Arc<Mutex<Vec<Request>>>,
    mode: Arc<AtomicU8>,
    /// The ids of the rules whose changes, and the names of the new rules,
    /// that it refuses with 400.
    refused: Arc<Mutex<Vec<String>>>,
    /// How many writes it does before it answers each write with 429.
    writes_left: Arc<AtomicUsize>,
}

impl Outlook {
    async fn start() -> Self {
        let rules = Arc::new(Mutex::new(Vec::<Value>::new()));
        let mode = Arc::new(AtomicU8::new(WORKS));
        let refused = Arc::new(Mutex::new(Vec::<String>::new()));
        let writes_left = Arc::new(AtomicUsize::new(usize::MAX));
        let (kept, answer_mode) = (Arc::clone(&rules), Arc::clone(&mode));
        let (refusing, left) = (Arc::clone(&refused), Arc::clone(&writes_left));
        let made = AtomicUsize::new(0);
        let (origin, requests) = server(move |(method, target, body)| {
            let busy = (429, json!({ "error": { "message": "Too many requests" } }));
            match answer_mode.load(Ordering::SeqCst) {
                REFUSES_TOKEN => return (401, json!({ "error": { "message": "Unauthorized" } })),
                BUSY => return busy,
                _ => {}
            }
            let write = || {
                left.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| match left {
                    0 => None,
                    usize::MAX => Some(usize::MAX),
                    left => Some(left - 1),
                })
            };
            if method != "GET" && write().is_err() {
                return busy;
            }
            let refuse = |what: &Value| refusing.lock().unwrap().iter().any(|id| what == id);
            let bad = (400, json!({ "error": { "message": "Bad request" } }));
            let mut rules = kept.lock().unwrap();
            let folders = |list: Value| (200, json!({ "value": list }));
            let id = target.strip_prefix(&format!("{RULES}/"));
            match (method.as_str(), target.as_str()) {
                ("GET", RULES) => (200, json!({ "value": *rules })),
                ("POST", RULES) => {
                    let mut rule: Value = serde_json::from_str(body).unwrap();
                    if refuse(&rule["displayName"]) {
                        return bad;
                    }
                    rule["id"] = json!(format!("R{}", made.fetch_add(1, Ordering::SeqCst)));
                    rule["hasError"] = json!(false);
                    rules.push(rule.clone());
                    (201, rule)
                }
                ("PATCH", _) if id.is_some() => {
                    let fields: Value = serde_json::from_str(body).unwrap();
                    if refuse(&json!(id.unwrap())) {
                        return bad;
                    }
                    let Some(rule) = rules.iter_mut().find(|rule| rule["id"] == id.unwrap()) else {
                        return (404, json!({ "error": { "message": "Not found" } }));
                    };
                    for (key, value) in fields.as_object().unwrap() {
                        rule[key] = value.clone();
                    }
                    (200, rule.clone())
                }
                ("DELETE", _) if id.is_some() => {
                    if refuse(&json!(id.unwrap())) {
                        return bad;
                    }
                    rules.retain(|rule| rule["id"] != id.unwrap());
                    (204, json!(null))
                }
                ("GET", "/v1.0/me/mailFolders?$top=100&$select=id,displayName") => folders(json!([
                    { "id": "inbox-id", "displayName": "Posteingang" },
                    { "id": "bills-id", "displayName": "Bills" },
                    { "id": "archive-id", "displayName": "Archive" },
                    { "id": "deleted-id", "displayName": "Gelöschte Elemente" },
                    { "id": "junk-id", "displayName": "Junk Email" },
                ])),
                (
                    "GET",
                    "/v1.0/me/mailFolders/inbox/childFolders?$top=100&$select=id,displayName",
                )
                | (
                    "GET",
                    "/v1.0/me/mailFolders/inbox-id/childFolders?$top=100&$select=id,displayName",
                ) => folders(json!([{ "id": "receipts-id", "displayName": "Receipts" }])),
                ("GET", "/v1.0/me/mailFolders/deleteditems?$select=id") => {
                    (200, json!({ "id": "deleted-id" }))
                }
                ("GET", "/v1.0/me/mailFolders/inbox?$select=id") => {
                    (200, json!({ "id": "inbox-id" }))
                }
                (method, target) => panic!("unexpected {method} {target}"),
            }
        })
        .await;
        Self {
            origin,
            rules,
            requests,
            mode,
            refused,
            writes_left,
        }
    }

    /// Refuses the changes to rule `id` and its delete, or a new rule with
    /// name `id`.
    fn refuse(&self, id: &str) {
        self.refused.lock().unwrap().push(id.into());
    }

    fn take_all(&self) {
        self.refused.lock().unwrap().clear();
    }

    /// Does `count` more writes, then answers each write with 429.
    fn writes(&self, count: usize) {
        self.writes_left.store(count, Ordering::SeqCst);
    }

    fn rules(&self) -> Vec<Value> {
        self.rules.lock().unwrap().clone()
    }

    fn rule(&self, id: &str) -> Option<Value> {
        self.rules().into_iter().find(|rule| rule["id"] == id)
    }

    fn add(&self, rule: Value) {
        self.rules.lock().unwrap().push(rule);
    }

    fn change(&self, id: &str, change: impl FnOnce(&mut Value)) {
        let mut rules = self.rules.lock().unwrap();
        change(rules.iter_mut().find(|rule| rule["id"] == id).unwrap());
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// The writes to the inbox rules since the first `from`: method, the
    /// id of the rule, and the body.
    fn writes_since(&self, from: usize) -> Vec<(String, String, Value)> {
        self.requests.lock().unwrap()[from..]
            .iter()
            .filter(|(method, target, _)| method != "GET" && target.starts_with(RULES))
            .map(|(method, target, body)| {
                let id = target.strip_prefix(RULES).unwrap().trim_start_matches('/');
                let body = serde_json::from_str(body).unwrap_or(Value::Null);
                (method.clone(), id.to_owned(), body)
            })
            .collect()
    }

    fn set(&self, mode: u8) {
        self.mode.store(mode, Ordering::SeqCst);
    }
}

/// A core with Microsoft account 1, sam@work.example, which may change its
/// Outlook settings, with the sync with Outlook on, and `outlook` in place
/// of Graph. Its IMAP folders are Bills (2), INBOX/Receipts (3), Archive
/// (4), Deleted Items (5) and Junk Email (6).
async fn core(directory: &tempfile::TempDir, outlook: &Outlook) -> Core {
    let credentials = Arc::new(DevelopmentFileCredentialStore::new(
        directory.path().join("credentials.json"),
    ));
    let paths = Paths::for_tests(directory.path());
    TEST_GRAPH
        .lock()
        .unwrap()
        .insert(paths.data_dir.clone(), outlook.origin.clone());
    let core = Core::start_mail_ui_with_credentials(paths, credentials)
        .await
        .unwrap();
    core.db
        .write(move |conn| {
            crate::db::testutil::seed_account(conn);
            conn.execute_batch(
                "UPDATE accounts SET provider = 'microsoft', mail_protocol = 'imap',
                                     auth_kind = 'oauth2', email = 'sam@work.example'
                 WHERE id = 1;
                 INSERT INTO folders (id, account_id, path, delimiter, role) VALUES
                   (2, 1, 'Bills', '/', NULL), (3, 1, 'INBOX/Receipts', '/', NULL),
                   (4, 1, 'Archive', '/', 'archive'), (5, 1, 'Deleted Items', '/', 'trash'),
                   (6, 1, 'Junk Email', '/', 'spam');",
            )?;
            let mut settings = repo::settings::get(conn)?;
            settings.rules_sync_outlook = true;
            repo::settings::set(conn, &settings)?;
            repo::server_rules::set_mirror(
                conn,
                1,
                &Mirror {
                    allowed: true,
                    ..Mirror::default()
                },
            )
        })
        .await
        .unwrap();
    core
}

fn condition(field: RuleField, op: RuleOp, value: &str) -> RuleCondition {
    RuleCondition {
        field,
        header: String::new(),
        op,
        value: value.into(),
        negate: false,
    }
}

fn from(address: &str) -> RuleCondition {
    condition(RuleField::From, RuleOp::Is, address)
}

fn rule(name: &str, conditions: Vec<RuleCondition>, actions: Vec<RuleAction>) -> MailRule {
    MailRule {
        id: 0,
        account_id: Some(1),
        name: name.into(),
        enabled: true,
        match_all: true,
        conditions,
        actions,
        stop: false,
    }
}

/// An inbox rule as Graph lists it, which marks mail from `address` as
/// read.
fn inbox_rule(id: &str, name: &str, sequence: i64, address: &str) -> Value {
    json!({
        "id": id,
        "displayName": name,
        "sequence": sequence,
        "isEnabled": true,
        "conditions": { "fromAddresses": [{ "emailAddress": { "address": address } }] },
        "actions": { "markAsRead": true },
    })
}

/// The user's inbox rule that forwards mail, which rules can't do.
fn forward(sequence: i64) -> Value {
    json!({
        "id": "forward",
        "displayName": "Forward to Sam",
        "sequence": sequence,
        "isEnabled": true,
        "conditions": { "fromAddresses": [{ "emailAddress": { "address": "boss@work.example" } }] },
        "actions": {
            "forwardTo": [{ "emailAddress": { "address": "sam@home.example" } }],
        },
    })
}

/// Saves `rule` as an edit on this device does.
async fn put(core: &Core, rule: MailRule) -> MailRule {
    core.db
        .write(move |conn| repo::rules::save(conn, &rule, now_ms()))
        .await
        .unwrap()
}

async fn get(core: &Core, id: i64) -> Option<MailRule> {
    core.db
        .read(move |conn| repo::rules::get(conn, id))
        .await
        .unwrap()
}

async fn rules(core: &Core) -> Vec<MailRule> {
    core.db.read(|conn| repo::rules::list(conn)).await.unwrap()
}

async fn reorder(core: &Core, ids: Vec<i64>) {
    core.db
        .write(move |conn| repo::rules::reorder(conn, &ids))
        .await
        .unwrap();
}

async fn try_sync(core: &Core) -> Result<ServerRules> {
    let config = core
        .db
        .read(|conn| repo::accounts::get_config(conn, 1))
        .await
        .unwrap()
        .unwrap();
    crate::server_rules::mirror_now(&core.sync_ctx(), &config, None)
        .await
        .map(Option::unwrap)
}

async fn sync(core: &Core) -> ServerRules {
    try_sync(core).await.unwrap()
}

async fn state(core: &Core) -> Option<State> {
    core.db
        .read(|conn| state::read(conn, 1, SyncProvider::Outlook, "sam@work.example"))
        .await
        .unwrap()
}

async fn link_of(core: &Core, rule_id: i64) -> Option<Link> {
    state(core)
        .await?
        .links
        .into_iter()
        .find(|link| link.rule_id == rule_id)
}

async fn log(core: &Core) -> Vec<SyncLogEntry> {
    core.rule_sync_log(20).await.unwrap()
}

/// Waits until `done` holds, as for a pass that a change starts.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} never happened");
}

/// Account 1 with rule News, which files mail from news@shop.example in
/// Bills and shows it under Important, synced once with Outlook, which had
/// none.
async fn synced(directory: &tempfile::TempDir, outlook: &Outlook) -> (Core, MailRule) {
    let core = core(directory, outlook).await;
    let news = put(
        &core,
        rule(
            "News",
            vec![from("news@shop.example")],
            vec![
                RuleAction::Move { folder: 2 },
                RuleAction::ShowIn {
                    tab: "important".into(),
                },
            ],
        ),
    )
    .await;
    sync(&core).await;
    (core, news)
}

#[tokio::test]
async fn the_first_sync_takes_over_the_rules_of_the_one_way_push() {
    // O1.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    let bills = put(
        &core,
        MailRule {
            match_all: false,
            ..rule(
                "Bills",
                vec![from("a@shop.example"), from("b@shop.example")],
                vec![RuleAction::Move { folder: 2 }],
            )
        },
    )
    .await;
    // The one-way push made an inbox rule for each address of Bills, and
    // one for a rule that is gone.
    let legacy = |id: &str, name: &str, sequence: i64, address: &str| {
        json!({
            "id": id,
            "displayName": name,
            "sequence": sequence,
            "isEnabled": true,
            "conditions": { "fromAddresses": [{ "emailAddress": { "address": address } }] },
            "actions": { "moveToFolder": "bills-id", "stopProcessingRules": true },
        })
    };
    outlook.add(forward(1));
    outlook.add(legacy("L1", "Flectar Mail: Bills", 2, "a@shop.example"));
    outlook.add(legacy("L2", "Flectar Mail: Bills (2)", 3, "b@shop.example"));
    outlook.add(legacy("L3", "Flectar Mail: Old", 4, "old@shop.example"));
    core.db
        .write(|conn| {
            repo::server_rules::set_mirror(
                conn,
                1,
                &Mirror {
                    allowed: true,
                    ids: vec!["L1".into(), "L2".into(), "L3".into()],
                    ..Mirror::default()
                },
            )
        })
        .await
        .unwrap();
    let before = outlook.count();
    sync(&core).await;

    let writes = outlook.writes_since(before);
    // The app's two items for Bills go, and one item comes.
    assert!(writes.contains(&("DELETE".into(), "L1".into(), Value::Null)));
    assert!(writes.contains(&("DELETE".into(), "L2".into(), Value::Null)));
    let link = link_of(&core, bills.id).await.unwrap();
    assert_eq!(link.origin, Origin::App);
    let made = outlook.rule(&link.server_id).unwrap();
    assert_eq!(made["displayName"], "Bills");
    assert_eq!(
        made["conditions"],
        json!({ "fromAddresses": [
            { "emailAddress": { "address": "a@shop.example" } },
            { "emailAddress": { "address": "b@shop.example" } },
        ] })
    );
    // The app's item of a rule that is gone becomes a rule, without the
    // prefix, here and on Outlook, with the same id.
    let old = rules(&core)
        .await
        .into_iter()
        .find(|rule| rule.id != bills.id)
        .unwrap();
    assert_eq!(old.name, "Old");
    assert_eq!(link_of(&core, old.id).await.unwrap().server_id, "L3");
    assert_eq!(outlook.rule("L3").unwrap()["displayName"], "Old");
    // The user's rule that forwards stays as it is, read-only.
    assert!(writes.iter().all(|(_, id, _)| id != "forward"));
    assert_eq!(outlook.rule("forward").unwrap(), forward(1));
    let state = state(&core).await.unwrap();
    assert_eq!(state.read_only.len(), 1);
    assert_eq!(state.read_only[0].server_id, "forward");
    assert_eq!(state.read_only[0].why, ReadOnlyWhy::Forward);
    // Outlook runs them in the order here, after the rule that forwards.
    assert_eq!(outlook.rules().len(), 3);
    assert!(made["sequence"].as_i64() > Some(1));
    assert!(made["sequence"].as_i64() < outlook.rule("L3").unwrap()["sequence"].as_i64());

    let log = log(&core).await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].activity.agent, "Outlook");
    assert_eq!(log[0].activity.tool, "rules-sync");
    assert_eq!(
        log[0].event,
        Some(SyncEvent::Merged {
            email: "sam@work.example".into(),
            from_server: 1,
            from_device: 1,
            same: 0,
        })
    );
    let mirror = core
        .db
        .read(|conn| repo::server_rules::mirror(conn, 1))
        .await
        .unwrap();
    assert!(mirror.ids.is_empty() && mirror.allowed);

    // Again, nothing changes.
    let before = outlook.count();
    let checked = sync(&core).await;
    assert_eq!(checked.state, ServerRulesState::Runs);
    assert_eq!(checked.on_server, vec![bills.id, old.id]);
    assert!(outlook.writes_since(before).is_empty());
}

#[tokio::test]
async fn an_edit_here_changes_the_outlook_rule_in_place() {
    // O2.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, news) = synced(&directory, &outlook).await;
    let link = link_of(&core, news.id).await.unwrap();
    assert_eq!(link.server_id, "R0");
    let made = outlook.rule("R0").unwrap();
    assert_eq!(made["displayName"], "News");
    assert_eq!(made["actions"], json!({ "moveToFolder": "bills-id" }));
    // The tab stays on this device.
    assert_eq!(link.local.tabs, vec!["important".to_owned()]);

    let before = outlook.count();
    let edited = put(
        &core,
        MailRule {
            name: "Shop news".into(),
            stop: true,
            conditions: vec![from("letters@shop.example")],
            ..news.clone()
        },
    )
    .await;
    sync(&core).await;
    let writes = outlook.writes_since(before);
    assert_eq!(writes.len(), 1);
    assert_eq!(
        (writes[0].0.as_str(), writes[0].1.as_str()),
        ("PATCH", "R0")
    );
    let changed = outlook.rule("R0").unwrap();
    assert_eq!(changed["displayName"], "Shop news");
    assert_eq!(
        changed["conditions"]["fromAddresses"][0]["emailAddress"]["address"],
        "letters@shop.example"
    );
    assert_eq!(changed["actions"]["stopProcessingRules"], json!(true));
    assert_eq!(get(&core, news.id).await, Some(edited.clone()));

    // Off here is off on Outlook, and the rule stays there.
    let before = outlook.count();
    put(
        &core,
        MailRule {
            enabled: false,
            ..edited
        },
    )
    .await;
    sync(&core).await;
    let writes = outlook.writes_since(before);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "PATCH");
    assert_eq!(outlook.rule("R0").unwrap()["isEnabled"], json!(false));

    // A delete here deletes it on Outlook.
    core.db
        .write(move |conn| repo::rules::delete(conn, news.id))
        .await
        .unwrap();
    let before = outlook.count();
    sync(&core).await;
    assert_eq!(
        outlook.writes_since(before),
        vec![("DELETE".into(), "R0".into(), Value::Null)]
    );
    assert!(outlook.rules().is_empty());
}

#[tokio::test]
async fn an_outlook_edit_of_the_name_and_switch_changes_the_rule() {
    // O3.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, news) = synced(&directory, &outlook).await;
    outlook.change("R0", |rule| {
        rule["displayName"] = json!("Newsletters");
        rule["isEnabled"] = json!(false);
    });
    let before = outlook.count();
    sync(&core).await;
    assert!(outlook.writes_since(before).is_empty());
    let changed = get(&core, news.id).await.unwrap();
    assert_eq!(changed.name, "Newsletters");
    assert!(!changed.enabled);
    // The tab stays.
    assert_eq!(changed.actions, news.actions);
    let entry = log(&core).await.remove(0);
    assert_eq!(entry.activity.agent, "Outlook");
    assert_eq!(
        entry.event,
        Some(SyncEvent::Changed {
            name: "Newsletters".into()
        })
    );

    // A delete on Outlook deletes the rule, until undo.
    outlook.rules.lock().unwrap().clear();
    sync(&core).await;
    assert_eq!(get(&core, news.id).await, None);
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::Deleted {
            name: "Newsletters".into()
        })
    );
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    assert_eq!(get(&core, news.id).await, Some(changed));
    until("the rule came back to Outlook", || {
        outlook.rules().len() == 1
    })
    .await;
}

/// Account 1 with rules Y and X from Outlook, which runs Y, then the rule
/// that forwards, then X, as `sequences` tells.
async fn y_and_x(
    directory: &tempfile::TempDir,
    outlook: &Outlook,
    sequences: [i64; 3],
) -> (Core, i64, i64) {
    let core = core(directory, outlook).await;
    outlook.add(inbox_rule("Y", "Y", sequences[0], "y@shop.example"));
    outlook.add(forward(sequences[1]));
    outlook.add(inbox_rule("X", "X", sequences[2], "x@shop.example"));
    sync(&core).await;
    let ids = rules(&core).await;
    assert_eq!(
        ids.iter()
            .map(|rule| rule.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Y", "X"]
    );
    (core, ids[0].id, ids[1].id)
}

#[tokio::test]
async fn a_move_here_changes_the_places_of_synced_rules_alone() {
    // O4.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, y, x) = y_and_x(&directory, &outlook, [1, 2, 3]).await;
    let before = outlook.count();
    reorder(&core, vec![x, y]).await;
    sync(&core).await;
    let mut writes = outlook.writes_since(before);
    writes.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        writes,
        vec![
            ("PATCH".into(), "X".into(), json!({ "sequence": 1 })),
            ("PATCH".into(), "Y".into(), json!({ "sequence": 3 })),
        ]
    );
    // The rule that forwards keeps its place, between them.
    assert_eq!(outlook.rule("forward").unwrap()["sequence"], json!(2));
    assert_eq!(link_of(&core, x).await.unwrap().sequence, Some(1));
    assert!(log(&core).await.iter().all(|entry| entry.event
        != Some(SyncEvent::MoveRefused {
            name: "Forward to Sam".into()
        })));
    // Again, nothing changes.
    let before = outlook.count();
    sync(&core).await;
    assert!(outlook.writes_since(before).is_empty());
}

#[tokio::test]
async fn a_read_only_rule_keeps_the_place_where_outlook_runs_it() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    // Graph lists the rule that forwards first, but Outlook runs it last.
    outlook.add(forward(3));
    outlook.add(inbox_rule("Y", "Y", 1, "y@shop.example"));
    outlook.add(inbox_rule("X", "X", 2, "x@shop.example"));
    sync(&core).await;
    assert_eq!(rules_before(&core).await, Some(2));
    // A delete here counts at once, also when Outlook refuses it.
    let y = rules(&core).await[0].id;
    core.db
        .write(move |conn| repo::rules::delete(conn, y))
        .await
        .unwrap();
    assert_eq!(rules_before(&core).await, Some(1));
    outlook.refuse("Y");
    sync(&core).await;
    assert_eq!(state(&core).await.unwrap().doomed, vec!["Y".to_owned()]);
    assert_eq!(rules_before(&core).await, Some(1));
}

/// How many rules Settings shows before the first read-only rule.
async fn rules_before(core: &Core) -> Option<usize> {
    core.rule_sync_view().await.unwrap()[0].read_only[0].rules_before
}

#[tokio::test]
async fn a_move_that_needs_a_read_only_rule_to_move_goes_back() {
    // O4: Y and X have one place, just before the rule that forwards, so X
    // can't come after Y without a move of that rule.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, y, x) = y_and_x(&directory, &outlook, [1, 2, 1]).await;
    reorder(&core, vec![x, y]).await;
    let before = outlook.count();
    sync(&core).await;
    assert!(outlook.writes_since(before).is_empty());
    // The rules went back to Outlook's order.
    let order = rules(&core)
        .await
        .into_iter()
        .map(|rule| rule.id)
        .collect::<Vec<_>>();
    assert_eq!(order, vec![y, x]);
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::MoveRefused {
            name: "Forward to Sam".into()
        })
    );
    assert_eq!(entry.activity.agent, "Outlook");
    // The next pass doesn't try again.
    let entries = log(&core).await.len();
    sync(&core).await;
    assert!(outlook.writes_since(before).is_empty());
    assert_eq!(log(&core).await.len(), entries);
}

#[tokio::test]
async fn an_outlook_reorder_moves_the_rules_here_until_undo() {
    // O5.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    outlook.add(inbox_rule("A", "A", 1, "a@shop.example"));
    outlook.add(inbox_rule("B", "B", 2, "b@shop.example"));
    outlook.add(inbox_rule("C", "C", 3, "c@shop.example"));
    sync(&core).await;
    let ids = rules(&core)
        .await
        .into_iter()
        .map(|rule| rule.id)
        .collect::<Vec<_>>();
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    // A rule that stays on this device, as Outlook can't star mail.
    let star = put(
        &core,
        rule(
            "Star",
            vec![from("vip@shop.example")],
            vec![RuleAction::Star],
        ),
    )
    .await;
    reorder(&core, vec![a, star.id, b, c]).await;
    sync(&core).await;

    // Outlook runs C first, and A last.
    outlook.change("C", |rule| rule["sequence"] = json!(1));
    outlook.change("A", |rule| rule["sequence"] = json!(3));
    let before = outlook.count();
    sync(&core).await;
    assert!(outlook.writes_since(before).is_empty());
    let order = || async {
        rules(&core)
            .await
            .into_iter()
            .map(|rule| rule.id)
            .collect::<Vec<_>>()
    };
    // The rule that stays here keeps its place.
    assert_eq!(order().await, vec![c, star.id, b, a]);
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::Reordered {
            email: "sam@work.example".into()
        })
    );
    // Undo puts the order here back, and a pass puts it on Outlook.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    assert_eq!(order().await, vec![a, star.id, b, c]);
    until("Outlook took the order back", || {
        outlook.rule("A").unwrap()["sequence"] == json!(1)
            && outlook.rule("C").unwrap()["sequence"] == json!(3)
    })
    .await;
}

#[tokio::test]
async fn a_negated_condition_goes_to_exceptions_and_back() {
    // O6.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    let bills = put(
        &core,
        rule(
            "Bills",
            vec![
                from("billing@shop.example"),
                RuleCondition {
                    negate: true,
                    ..condition(RuleField::Subject, RuleOp::Contains, "newsletter")
                },
            ],
            vec![RuleAction::MarkRead],
        ),
    )
    .await;
    sync(&core).await;
    let made = outlook.rule("R0").unwrap();
    assert_eq!(
        made["exceptions"],
        json!({ "subjectContains": ["newsletter"] })
    );
    outlook.change("R0", |rule| {
        rule["exceptions"] = json!({ "subjectContains": ["advert"] });
    });
    sync(&core).await;
    let changed = get(&core, bills.id).await.unwrap();
    assert_eq!(
        changed.conditions[1],
        RuleCondition {
            negate: true,
            ..condition(RuleField::Subject, RuleOp::Contains, "advert")
        }
    );
    // Without the exception here, it goes from Outlook too.
    put(
        &core,
        MailRule {
            conditions: vec![from("billing@shop.example")],
            ..changed
        },
    )
    .await;
    sync(&core).await;
    let rule = outlook.rule("R0").unwrap();
    assert!(
        rule.get("exceptions")
            .and_then(Value::as_object)
            .is_none_or(|exceptions| exceptions.is_empty())
    );
    assert_eq!(link_of(&core, bills.id).await.unwrap().server_id, "R0");
}

#[tokio::test]
async fn a_refused_token_asks_to_allow_again_and_writes_nothing() {
    // O7.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, news) = synced(&directory, &outlook).await;
    put(
        &core,
        MailRule {
            name: "Shop news".into(),
            ..news
        },
    )
    .await;
    outlook.set(REFUSES_TOKEN);
    let before = outlook.count();
    let checked = sync(&core).await;
    assert_eq!(checked.state, ServerRulesState::Allow);
    assert!(outlook.writes_since(before).is_empty());
    // Allowed again, the edit goes.
    outlook.set(WORKS);
    sync(&core).await;
    assert_eq!(outlook.rule("R0").unwrap()["displayName"], "Shop news");
}

#[tokio::test]
async fn a_busy_outlook_stops_the_pass_until_the_next() {
    // O8.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, news) = synced(&directory, &outlook).await;
    let was = state(&core).await.unwrap();
    put(
        &core,
        MailRule {
            name: "Shop news".into(),
            ..news.clone()
        },
    )
    .await;
    outlook.set(BUSY);
    assert!(matches!(try_sync(&core).await, Err(CoreError::Network(_))));
    // Nothing counts as synced.
    assert_eq!(state(&core).await.unwrap(), was);
    outlook.set(WORKS);
    let checked = sync(&core).await;
    assert_eq!(checked.state, ServerRulesState::Runs);
    assert_eq!(checked.on_server, vec![news.id]);
    assert_eq!(outlook.rule("R0").unwrap()["displayName"], "Shop news");
}

#[tokio::test]
async fn a_pass_writes_to_outlook_at_most_fifty_times() {
    // O9.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    core.db
        .write(|conn| {
            for at in 0..55 {
                let rule = rule(
                    &format!("Rule {at}"),
                    vec![from(&format!("sender{at}@shop.example"))],
                    vec![RuleAction::MarkRead],
                );
                repo::rules::save(conn, &rule, now_ms())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let checked = sync(&core).await;
    assert_eq!(outlook.rules().len(), MOST_WRITES);
    assert_eq!(checked.on_server.len(), MOST_WRITES);
    let checked = sync(&core).await;
    assert_eq!(outlook.rules().len(), 55);
    assert_eq!(checked.on_server.len(), 55);
    // In the order here.
    let mut made = outlook.rules();
    made.sort_by_key(|rule| rule["sequence"].as_i64());
    let names = made
        .iter()
        .map(|rule| rule["displayName"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let wanted = (0..55).map(|at| format!("Rule {at}")).collect::<Vec<_>>();
    assert_eq!(names, wanted);
}

/// An account whose mail comes through Graph names its folders as Outlook
/// shows them, in the language of the user.
#[tokio::test]
async fn an_account_with_graph_mail_syncs_its_rules_both_ways() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    core.db
        .write(|conn| {
            conn.execute_batch(
                "UPDATE accounts SET mail_protocol = 'graph' WHERE id = 1;
                 UPDATE folders SET path = 'Posteingang / Receipts', delimiter = ' / '
                 WHERE id = 3;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    outlook.add(inbox_rule("R", "Read", 1, "read@shop.example"));
    let receipts = put(
        &core,
        rule(
            "Receipts",
            vec![from("shop@shop.example")],
            vec![RuleAction::Move { folder: 3 }],
        ),
    )
    .await;
    sync(&core).await;

    let link = link_of(&core, receipts.id).await.unwrap();
    let made = outlook.rule(&link.server_id).unwrap();
    assert_eq!(made["actions"]["moveToFolder"], "receipts-id");
    let names = rules(&core)
        .await
        .into_iter()
        .map(|rule| rule.name)
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"Read".to_owned()));
}

#[tokio::test]
async fn with_the_sync_off_the_rules_go_to_outlook_one_way() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    core.db
        .write(|conn| {
            let mut settings = repo::settings::get(conn)?;
            settings.rules_sync_outlook = false;
            repo::settings::set(conn, &settings)?;
            repo::server_rules::set_mirror(conn, 1, &Mirror::default())
        })
        .await
        .unwrap();
    put(
        &core,
        rule(
            "News",
            vec![from("news@shop.example")],
            vec![RuleAction::MarkRead],
        ),
    )
    .await;
    // The one-way push asks first, and Outlook hears nothing.
    assert_eq!(sync(&core).await.state, ServerRulesState::Allow);
    assert_eq!(outlook.count(), 0);
    assert_eq!(state(&core).await, None);
    assert!(log(&core).await.is_empty());
}

#[tokio::test]
async fn a_refused_change_keeps_the_rule_here_and_the_other_writes_go_on() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    let mark =
        |name: &str, address: &str| rule(name, vec![from(address)], vec![RuleAction::MarkRead]);
    let a = put(&core, mark("A", "a@shop.example")).await;
    let b = put(&core, mark("B", "b@shop.example")).await;
    sync(&core).await;
    let (a_item, b_item) = ("R0", "R1");
    assert_eq!(link_of(&core, a.id).await.unwrap().server_id, a_item);
    put(
        &core,
        MailRule {
            name: "A2".into(),
            ..a.clone()
        },
    )
    .await;
    put(
        &core,
        MailRule {
            name: "B2".into(),
            ..b
        },
    )
    .await;
    outlook.refuse(a_item);
    let checked = sync(&core).await;
    assert_eq!(checked.state, ServerRulesState::Runs);
    assert_eq!(outlook.rule(a_item).unwrap()["displayName"], "A");
    assert_eq!(outlook.rule(b_item).unwrap()["displayName"], "B2");
    assert!(checked.here.contains(&RuleHere {
        rule_id: a.id,
        why: RuleHereWhy::Unsupported,
    }));
    // Once Outlook takes it, the edit goes.
    outlook.take_all();
    sync(&core).await;
    assert_eq!(outlook.rule(a_item).unwrap()["displayName"], "A2");
}

#[tokio::test]
async fn a_refused_delete_lets_the_other_writes_go_on_and_a_read_only_rule_stays() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    let mark =
        |name: &str, address: &str| rule(name, vec![from(address)], vec![RuleAction::MarkRead]);
    let a = put(&core, mark("A", "a@shop.example")).await;
    let b = put(&core, mark("B", "b@shop.example")).await;
    sync(&core).await;
    let (a_item, b_item) = ("R0", "R1");
    core.db
        .write(move |conn| repo::rules::delete(conn, a.id))
        .await
        .unwrap();
    put(
        &core,
        MailRule {
            name: "B2".into(),
            ..b
        },
    )
    .await;
    outlook.refuse(a_item);
    let checked = sync(&core).await;
    assert_eq!(checked.state, ServerRulesState::Runs);
    assert!(outlook.rule(a_item).is_some());
    assert_eq!(outlook.rule(b_item).unwrap()["displayName"], "B2");
    assert_eq!(state(&core).await.unwrap().doomed, vec![a_item.to_owned()]);
    // Outlook marks the item read-only: the app no longer deletes it.
    outlook.change(a_item, |item| item["isReadOnly"] = json!(true));
    outlook.take_all();
    let from = outlook.count();
    sync(&core).await;
    assert!(outlook.writes_since(from).is_empty());
    let state = state(&core).await.unwrap();
    assert!(state.doomed.is_empty());
    assert!(state.read_only.iter().any(|item| item.server_id == a_item));
}

#[tokio::test]
async fn a_linked_rule_that_outlook_marks_read_only_gets_no_writes() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, news) = synced(&directory, &outlook).await;
    let item = link_of(&core, news.id).await.unwrap().server_id;
    // Only the mark changes, as when Outlook on the desktop adds a
    // condition that only it knows.
    outlook.change(&item, |rule| rule["isReadOnly"] = json!(true));
    let before = outlook.rule(&item).unwrap();
    put(
        &core,
        MailRule {
            name: "News2".into(),
            ..news.clone()
        },
    )
    .await;
    let from = outlook.count();
    sync(&core).await;
    // The edit here gets an inbox rule of its own.
    assert!(
        outlook
            .writes_since(from)
            .iter()
            .all(|(method, id, _)| method == "POST" && *id != item)
    );
    assert_eq!(outlook.rule(&item).unwrap(), before);
    let state = state(&core).await.unwrap();
    assert!(
        state
            .read_only
            .iter()
            .any(|read_only| read_only.server_id == item)
    );
    assert_ne!(link_of(&core, news.id).await.unwrap().server_id, item);
}

#[tokio::test]
async fn a_rule_whose_outlook_rule_became_read_only_stays_after_undo() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, news) = synced(&directory, &outlook).await;
    let item = link_of(&core, news.id).await.unwrap().server_id;
    // Only the mark changes, and there is no edit here.
    outlook.change(&item, |rule| rule["isReadOnly"] = json!(true));
    let before = outlook.rule(&item).unwrap();
    let from = outlook.count();
    sync(&core).await;
    assert_eq!(get(&core, news.id).await, None);
    let entry = log(&core).await.remove(0);
    assert!(matches!(entry.event, Some(SyncEvent::NowReadOnly { .. })));
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    // The rule here gets an inbox rule of its own. It never becomes one
    // with the read-only rule, which has the same content.
    until("the rule came back to Outlook", || {
        outlook.rules().len() == 2
    })
    .await;
    sync(&core).await;
    sync(&core).await;
    assert_eq!(get(&core, news.id).await.unwrap().name, "News");
    assert_ne!(link_of(&core, news.id).await.unwrap().server_id, item);
    assert_eq!(outlook.rule(&item).unwrap(), before);
    assert!(
        outlook
            .writes_since(from)
            .iter()
            .all(|(_, id, _)| *id != item)
    );
}

#[tokio::test]
async fn a_one_way_rule_that_outlook_marks_read_only_stays() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    put(
        &core,
        rule(
            "Old",
            vec![from("old@shop.example")],
            vec![RuleAction::MarkRead],
        ),
    )
    .await;
    outlook.add(json!({
        "id": "L1",
        "displayName": "Flectar Mail: Old",
        "sequence": 1,
        "isEnabled": true,
        "hasError": true,
        "conditions": { "fromAddresses": [{ "emailAddress": { "address": "old@shop.example" } }] },
        "actions": { "markAsRead": true },
    }));
    core.db
        .write(|conn| {
            repo::server_rules::set_mirror(
                conn,
                1,
                &Mirror {
                    allowed: true,
                    ids: vec!["L1".into()],
                    ..Mirror::default()
                },
            )
        })
        .await
        .unwrap();
    let before = outlook.rule("L1").unwrap();
    let from = outlook.count();
    sync(&core).await;
    assert!(
        outlook
            .writes_since(from)
            .iter()
            .all(|(_, id, _)| id != "L1")
    );
    assert_eq!(outlook.rule("L1").unwrap(), before);
    let state = state(&core).await.unwrap();
    assert!(
        state
            .read_only
            .iter()
            .any(|read_only| read_only.server_id == "L1")
    );
}

#[tokio::test]
async fn a_rename_of_a_one_way_rule_that_stops_goes_at_the_next_pass() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    outlook.add(json!({
        "id": "L1",
        "displayName": "Flectar Mail: Old",
        "sequence": 1,
        "isEnabled": true,
        "conditions": { "fromAddresses": [{ "emailAddress": { "address": "old@shop.example" } }] },
        "actions": { "markAsRead": true },
    }));
    core.db
        .write(|conn| {
            repo::server_rules::set_mirror(
                conn,
                1,
                &Mirror {
                    allowed: true,
                    ids: vec!["L1".into()],
                    ..Mirror::default()
                },
            )
        })
        .await
        .unwrap();
    outlook.writes(0);
    assert!(try_sync(&core).await.is_err());
    let old = rules(&core).await.remove(0);
    assert_eq!(old.name, "Old");
    assert_eq!(
        outlook.rule("L1").unwrap()["displayName"],
        "Flectar Mail: Old"
    );
    outlook.writes(usize::MAX);
    sync(&core).await;
    assert_eq!(outlook.rule("L1").unwrap()["displayName"], "Old");
    assert_eq!(get(&core, old.id).await.unwrap().name, "Old");
}

#[tokio::test]
async fn a_one_way_rule_listed_after_its_twin_goes() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    let x = put(
        &core,
        rule(
            "X",
            vec![from("x@shop.example")],
            vec![RuleAction::MarkRead],
        ),
    )
    .await;
    outlook.add(inbox_rule("U1", "X", 1, "x@shop.example"));
    outlook.add(json!({
        "id": "L1",
        "displayName": "Flectar Mail: X",
        "sequence": 2,
        "isEnabled": true,
        "conditions": { "fromAddresses": [{ "emailAddress": { "address": "x@shop.example" } }] },
        "actions": { "markAsRead": true, "stopProcessingRules": true },
    }));
    core.db
        .write(|conn| {
            repo::server_rules::set_mirror(
                conn,
                1,
                &Mirror {
                    allowed: true,
                    ids: vec!["L1".into()],
                    ..Mirror::default()
                },
            )
        })
        .await
        .unwrap();
    sync(&core).await;
    assert_eq!(rules(&core).await.len(), 1);
    assert_eq!(link_of(&core, x.id).await.unwrap().server_id, "U1");
    assert_eq!(outlook.rule("L1"), None);
}

/// The ids of the rules here, in order.
async fn order(core: &Core) -> Vec<i64> {
    rules(core).await.into_iter().map(|rule| rule.id).collect()
}

/// The `sequence` of Outlook rule `id`.
fn sequence(outlook: &Outlook, id: &str) -> i64 {
    outlook.rule(id).unwrap()["sequence"].as_i64().unwrap()
}

/// Account 1 with rules A, B and C from Outlook, which runs them in this
/// order.
async fn a_b_c(directory: &tempfile::TempDir, outlook: &Outlook) -> (Core, [i64; 3]) {
    let core = core(directory, outlook).await;
    outlook.add(inbox_rule("A", "A", 1, "a@shop.example"));
    outlook.add(inbox_rule("B", "B", 2, "b@shop.example"));
    outlook.add(inbox_rule("C", "C", 3, "c@shop.example"));
    sync(&core).await;
    let ids = order(&core).await;
    (core, [ids[0], ids[1], ids[2]])
}

#[tokio::test]
async fn a_new_outlook_rule_keeps_its_place() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, [a, b, c]) = a_b_c(&directory, &outlook).await;
    // The user adds N on Outlook, before the others.
    for (id, sequence) in [("A", 2), ("B", 3), ("C", 4)] {
        outlook.change(id, |rule| rule["sequence"] = json!(sequence));
    }
    outlook.add(inbox_rule("N", "N", 1, "n@shop.example"));
    let before = outlook.count();
    sync(&core).await;
    assert!(outlook.writes_since(before).is_empty());
    let n = link_of_item(&core, "N").await;
    assert_eq!(order(&core).await, vec![n, a, b, c]);
}

/// The rule of Outlook rule `id`.
async fn link_of_item(core: &Core, id: &str) -> i64 {
    let state = state(core).await.unwrap();
    let link = state.links.iter().find(|link| link.server_id == id);
    link.unwrap().rule_id
}

#[tokio::test]
async fn a_move_that_stops_part_way_ends_at_the_next_pass() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, y, x) = y_and_x(&directory, &outlook, [1, 2, 3]).await;
    reorder(&core, vec![x, y]).await;
    // Outlook takes the move of Y, and then it is busy.
    outlook.writes(1);
    assert!(try_sync(&core).await.is_err());
    // The move of X, which Outlook does not have yet, counts.
    assert_eq!(rules_before(&core).await, Some(1));
    outlook.writes(usize::MAX);
    sync(&core).await;
    assert_eq!(
        [
            sequence(&outlook, "X"),
            sequence(&outlook, "forward"),
            sequence(&outlook, "Y")
        ],
        [1, 2, 3]
    );
    assert_eq!(rules_before(&core).await, Some(1));
    assert_eq!(order(&core).await, vec![x, y]);
    assert!(
        log(&core)
            .await
            .iter()
            .all(|entry| !matches!(entry.event, Some(SyncEvent::MoveRefused { .. })))
    );
    let before = outlook.count();
    sync(&core).await;
    assert!(outlook.writes_since(before).is_empty());
}

#[tokio::test]
async fn a_new_rule_that_outlook_refuses_moves_no_other_rule() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, [a, b, c]) = a_b_c(&directory, &outlook).await;
    let u = put(
        &core,
        rule(
            "U",
            vec![from("u@shop.example")],
            vec![RuleAction::MarkRead],
        ),
    )
    .await;
    reorder(&core, vec![a, u.id, b, c]).await;
    outlook.refuse("U");
    let checked = sync(&core).await;
    assert!(checked.here.contains(&RuleHere {
        rule_id: u.id,
        why: RuleHereWhy::Unsupported,
    }));
    let places = || {
        [
            sequence(&outlook, "A"),
            sequence(&outlook, "B"),
            sequence(&outlook, "C"),
        ]
    };
    let was = places();
    // The next pass tries again, and moves nothing.
    let before = outlook.count();
    sync(&core).await;
    let writes = outlook.writes_since(before);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "POST");
    assert_eq!(places(), was);
    // Once Outlook takes it, it goes to its place there.
    outlook.take_all();
    sync(&core).await;
    sync(&core).await;
    let u_item = link_of(&core, u.id).await.unwrap().server_id;
    let mut ids = ["A", u_item.as_str(), "B", "C"].map(|id| sequence(&outlook, id));
    let wanted = ids;
    ids.sort();
    assert_eq!(ids, wanted);
    assert_eq!(order(&core).await, vec![a, u.id, b, c]);
}

#[tokio::test]
async fn when_both_orders_change_the_order_here_wins_also_after_a_stop() {
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, [a, b, c]) = a_b_c(&directory, &outlook).await;
    reorder(&core, vec![b, a, c]).await;
    for (id, sequence) in [("B", 1), ("C", 2), ("A", 3)] {
        outlook.change(id, |rule| rule["sequence"] = json!(sequence));
    }
    // Outlook is busy for the moves.
    outlook.writes(0);
    assert!(try_sync(&core).await.is_err());
    outlook.writes(usize::MAX);
    sync(&core).await;
    assert_eq!(order(&core).await, vec![b, a, c]);
    let places = ["B", "A", "C"].map(|id| sequence(&outlook, id));
    assert!(places[0] < places[1] && places[1] < places[2]);
    // The log keeps Outlook's order, and undo gives it back.
    let newer = log(&core)
        .await
        .into_iter()
        .filter(|entry| matches!(entry.event, Some(SyncEvent::OrderLocalNewer { .. })))
        .collect::<Vec<_>>();
    assert_eq!(newer.len(), 1);
    assert!(
        core.undo_agent_activity(newer[0].activity.id)
            .await
            .unwrap()
    );
    assert_eq!(order(&core).await, vec![b, c, a]);
}

#[tokio::test]
async fn the_outlook_switch_with_consent_runs_the_first_merge() {
    // U6: the switch turns the sync on, and the first merge runs at once.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let core = core(&directory, &outlook).await;
    core.db
        .write(|conn| {
            let mut settings = repo::settings::get(conn)?;
            settings.rules_sync_outlook = false;
            repo::settings::set(conn, &settings)
        })
        .await
        .unwrap();
    assert_eq!(
        core.rules_sync_switches().await.unwrap().outlook_accounts,
        ["sam@work.example"]
    );
    let news = put(
        &core,
        rule(
            "News",
            vec![from("news@shop.example")],
            vec![RuleAction::MarkRead],
        ),
    )
    .await;
    outlook.add(forward(1));
    let checked = core
        .set_rules_sync(SyncProvider::Outlook, true)
        .await
        .unwrap();
    assert_eq!(checked[0].state, ServerRulesState::Runs);
    assert!(link_of(&core, news.id).await.is_some());
    assert_eq!(
        outlook.rules().len(),
        2,
        "News went there, the forward stays"
    );
    assert_eq!(state(&core).await.unwrap().read_only.len(), 1);
}

#[tokio::test]
async fn the_outlook_switch_off_calls_nothing_and_keeps_the_rules() {
    // U7: no call to Graph. The rules stay on both sides, and the one-way
    // push does not ask to put copies of them there.
    let directory = tempfile::tempdir().unwrap();
    let outlook = Outlook::start().await;
    let (core, news) = synced(&directory, &outlook).await;
    let (items, before, calls) = (outlook.rules(), rules(&core).await, outlook.count());
    let checked = core
        .set_rules_sync(SyncProvider::Outlook, false)
        .await
        .unwrap();
    assert_eq!(outlook.count(), calls, "no call to Graph");
    assert_eq!(outlook.rules(), items);
    assert_eq!(rules(&core).await, before);
    assert!(before.iter().any(|rule| rule.id == news.id));
    // A rule on a whole address could go to Outlook one way, but nothing
    // asks for it.
    assert_eq!(checked[0].state, ServerRulesState::Runs);
    assert_eq!(sync(&core).await.state, ServerRulesState::Runs);
    assert_eq!(outlook.count(), calls);
    assert_eq!(state(&core).await, None);
    let mirror = core
        .db
        .read(|conn| repo::server_rules::mirror(conn, 1))
        .await
        .unwrap();
    assert!(!mirror.allowed);
}
