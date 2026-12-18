//! The pass of the sync with Gmail (checks G1 to G12 of the design),
//! against a Gmail stand-in that keeps its filters in memory.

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

/// How the stand-in answers: as Gmail does.
const WORKS: u8 = 0;
/// It makes the next filter, but the answer is lost.
const LOSES: u8 = 1;
/// It fails each new filter with a server error.
const FAILS_CREATE: u8 = 2;
/// It fails each delete with a server error.
const FAILS_DELETE: u8 = 3;
/// Another device makes the next filter just before the app does.
const RACES: u8 = 4;
/// It refuses the next filter, as one that it can't keep.
const REFUSES: u8 = 5;
/// It holds the next list, as `HELD`, until the test sets another mode,
/// for at most 30 seconds.
const HOLDS_LIST: u8 = 6;
/// It holds the next new filter in the same way.
const HOLDS_CREATE: u8 = 7;
/// It holds a request now.
const HELD: u8 = 8;

/// A Gmail stand-in.
struct Gmail {
    origin: String,
    filters: Arc<Mutex<Vec<Value>>>,
    requests: Arc<Mutex<Vec<Request>>>,
    mode: Arc<AtomicU8>,
}

impl Gmail {
    async fn start() -> Self {
        let filters = Arc::new(Mutex::new(Vec::<Value>::new()));
        let mode = Arc::new(AtomicU8::new(WORKS));
        let (kept, answer_mode) = (Arc::clone(&filters), Arc::clone(&mode));
        let made = AtomicUsize::new(0);
        let (origin, requests) = server(move |(method, target, body)| {
            let held = match method.as_str() {
                "GET" => HOLDS_LIST,
                _ => HOLDS_CREATE,
            };
            if answer_mode.load(Ordering::SeqCst) == held {
                answer_mode.store(HELD, Ordering::SeqCst);
                // A test that fails while it holds a request must not hang.
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                while answer_mode.load(Ordering::SeqCst) == HELD
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let mut filters = kept.lock().unwrap();
            let path = "/gmail/v1/users/me/settings/filters";
            let mode = answer_mode.load(Ordering::SeqCst);
            let failed = || (503, json!({ "error": { "message": "Backend Error" } }));
            match method.as_str() {
                "GET" => {
                    assert_eq!(target, path);
                    if filters.is_empty() {
                        (200, json!({}))
                    } else {
                        (200, json!({ "filter": *filters }))
                    }
                }
                "POST" if mode == FAILS_CREATE => failed(),
                "POST" if mode == REFUSES => {
                    answer_mode.store(WORKS, Ordering::SeqCst);
                    (400, json!({ "error": { "message": "Invalid filter" } }))
                }
                "POST" => {
                    assert_eq!(target, path);
                    let mut filter: Value = serde_json::from_str(body).unwrap();
                    if mode == RACES {
                        answer_mode.store(WORKS, Ordering::SeqCst);
                        let mut raced = filter.clone();
                        raced["id"] = json!("raced");
                        filters.push(raced);
                    }
                    if filters.iter().any(|kept| {
                        kept["criteria"] == filter["criteria"] && kept["action"] == filter["action"]
                    }) {
                        return (
                            400,
                            json!({ "error": {
                                "message": "Filter already exists",
                                "errors": [{ "reason": "failedPrecondition" }],
                            } }),
                        );
                    }
                    filter["id"] = json!(format!("F{}", made.fetch_add(1, Ordering::SeqCst)));
                    filters.push(filter.clone());
                    if mode == LOSES {
                        answer_mode.store(WORKS, Ordering::SeqCst);
                        return failed();
                    }
                    (200, filter)
                }
                "DELETE" if mode == FAILS_DELETE => failed(),
                "DELETE" => {
                    let id = target.strip_prefix(&format!("{path}/")).unwrap();
                    filters.retain(|filter| filter["id"] != id);
                    (200, json!({}))
                }
                other => panic!("unexpected {other}"),
            }
        })
        .await;
        Self {
            origin,
            filters,
            requests,
            mode,
        }
    }

    fn filters(&self) -> Vec<Value> {
        self.filters.lock().unwrap().clone()
    }

    fn ids(&self) -> Vec<String> {
        self.filters()
            .iter()
            .map(|filter| filter["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The filter that does what `item` does, if Gmail has it.
    fn like(&self, item: &Value) -> Option<Value> {
        let form = gmail::canonical(item);
        self.filters()
            .into_iter()
            .find(|filter| gmail::canonical(filter) == form)
    }

    fn add(&self, filter: Value) {
        self.filters.lock().unwrap().push(filter);
    }

    fn remove(&self, id: &str) {
        self.filters
            .lock()
            .unwrap()
            .retain(|filter| filter["id"] != id);
    }

    /// The requests since the first `from`, as method and target.
    fn requests_since(&self, from: usize) -> Vec<(String, String)> {
        self.requests.lock().unwrap()[from..]
            .iter()
            .map(|(method, target, _)| (method.clone(), target.clone()))
            .collect()
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn set(&self, mode: u8) {
        self.mode.store(mode, Ordering::SeqCst);
    }
}

/// A core with Gmail account 1, ana@example.com, signed in, which may
/// change its Gmail settings: label Bills is folder 5 and label 6, label
/// Taxes folder 7 and label 8. The sync with Gmail is `on`, and `gmail`
/// stands in for Gmail.
async fn core(directory: &tempfile::TempDir, gmail: &Gmail, on: bool) -> Core {
    let credentials = Arc::new(DevelopmentFileCredentialStore::new(
        directory.path().join("credentials.json"),
    ));
    let paths = Paths::for_tests(directory.path());
    TEST_GMAIL
        .lock()
        .unwrap()
        .insert(paths.data_dir.clone(), gmail.origin.clone());
    let core = Core::start_mail_ui_with_credentials(paths, credentials)
        .await
        .unwrap();
    core.db
        .write(move |conn| {
            crate::db::testutil::seed_account(conn);
            conn.execute_batch(
                "UPDATE accounts SET provider = 'gmail', mail_protocol = 'gmail',
                                     auth_kind = 'oauth2', email = 'ana@example.com'
                 WHERE id = 1;
                 INSERT INTO folders (id, account_id, path, role) VALUES
                   (2, 1, 'TRASH', 'trash'), (3, 1, 'SPAM', 'spam'),
                   (4, 1, '[Gmail]/Archive', 'archive'), (5, 1, 'Bills', NULL),
                   (7, 1, 'Taxes', NULL);
                 INSERT INTO labels (id, name, color, keyword, position, scope,
                                     owner_account_id, origin)
                   VALUES (6, 'Bills', '#6b7280', 'Bills', 0, 'account', 1, 'provider'),
                          (8, 'Taxes', '#6b7280', 'Taxes', 1, 'account', 1, 'provider');
                 INSERT INTO gmail_labels (account_id, provider_id, name, kind, folder_id,
                                           local_label_id)
                   VALUES (1, 'Label_1', 'Bills', 'user', 5, 6),
                          (1, 'Label_2', 'Taxes', 'user', 7, 8),
                          (1, 'TRASH', 'TRASH', 'system', 2, NULL),
                          (1, 'SPAM', 'SPAM', 'system', 3, NULL);",
            )?;
            let mut settings = repo::settings::get(conn)?;
            settings.rules_sync_gmail = on;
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
    core.sync_ctx()
        .tokens
        .store_initial(
            1,
            "access".into(),
            Some(3600),
            Some("refresh".into()),
            "client".into(),
            None,
        )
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

fn from(value: &str) -> RuleCondition {
    condition(RuleField::From, RuleOp::Contains, value)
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
        .read(|conn| state::read(conn, 1, SyncProvider::Gmail, "ana@example.com"))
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
    for _ in 0..600 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} never happened");
}

/// A filter as Gmail lists it.
fn filter(id: &str, criteria: Value, action: Value) -> Value {
    json!({ "id": id, "criteria": criteria, "action": action })
}

/// Rule A, which archives mail from news.example, and rule B, which files
/// mail from billing@shop.example in Bills and shows it under Important.
fn a_and_b() -> (MailRule, MailRule) {
    (
        rule("A", vec![from("news.example")], vec![RuleAction::Archive]),
        rule(
            "Bills",
            vec![condition(
                RuleField::From,
                RuleOp::Is,
                "billing@shop.example",
            )],
            vec![
                RuleAction::Move { folder: 5 },
                RuleAction::ShowIn {
                    tab: "important".into(),
                },
            ],
        ),
    )
}

/// B's filter, as the user made it in Gmail.
fn b_filter(id: &str) -> Value {
    filter(
        id,
        json!({ "from": "billing@shop.example" }),
        json!({ "addLabelIds": ["Label_1"], "removeLabelIds": ["INBOX"] }),
    )
}

/// Account 1 with rules A and B, synced once with Gmail, which had B, a
/// filter on Invoice in the subject, and one that forwards.
async fn merged(directory: &tempfile::TempDir, gmail: &Gmail) -> (Core, MailRule, MailRule) {
    let core = core(directory, gmail, true).await;
    let (a, b) = a_and_b();
    let (a, b) = (put(&core, a).await, put(&core, b).await);
    gmail.add(b_filter("theirsB"));
    gmail.add(filter(
        "theirsC",
        json!({ "subject": "Invoice" }),
        json!({ "removeLabelIds": ["UNREAD"] }),
    ));
    gmail.add(filter(
        "forward",
        json!({ "from": "boss@work.example" }),
        json!({ "forward": "sam@work.example" }),
    ));
    sync(&core).await;
    (core, a, b)
}

#[tokio::test]
async fn with_the_sync_off_the_rules_go_to_gmail_one_way() {
    // G1: the push of before, which needs no list of filters while the
    // user hasn't allowed it.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, false).await;
    core.db
        .write(|conn| {
            repo::server_rules::set_mirror(conn, 1, &Mirror::default())?;
            Ok(())
        })
        .await
        .unwrap();
    let (a, _) = a_and_b();
    let a = put(&core, a).await;
    let checked = sync(&core).await;
    // The push puts sizes alone on Gmail.
    assert_eq!(checked.state, ServerRulesState::Runs);
    assert_eq!(
        checked.here,
        vec![RuleHere {
            rule_id: a.id,
            why: RuleHereWhy::Text,
        }]
    );
    assert_eq!(gmail.count(), 0);
    assert_eq!(state(&core).await, None);
    assert!(log(&core).await.is_empty());

    // On, but not allowed: the user is asked, and Gmail hears nothing.
    core.db
        .write(|conn| {
            let mut settings = repo::settings::get(conn)?;
            settings.rules_sync_gmail = true;
            repo::settings::set(conn, &settings)
        })
        .await
        .unwrap();
    assert_eq!(sync(&core).await.state, ServerRulesState::Allow);
    assert_eq!(gmail.count(), 0);
}

#[tokio::test]
async fn the_first_sync_merges_both_sides() {
    // G2.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, b) = merged(&directory, &gmail).await;

    assert_eq!(gmail.filters().len(), 4);
    let a_link = link_of(&core, a.id).await.unwrap();
    assert_eq!(a_link.origin, Origin::App);
    assert_eq!(a_link.server_id, "F0");
    assert_eq!(
        gmail
            .like(&json!({
                "criteria": { "from": "news.example" },
                "action": { "removeLabelIds": ["INBOX"] },
            }))
            .unwrap()["id"],
        "F0"
    );
    let b_link = link_of(&core, b.id).await.unwrap();
    assert_eq!(
        (b_link.server_id.as_str(), b_link.origin),
        ("theirsB", Origin::Merged)
    );
    // B keeps its name and its tab.
    assert_eq!(get(&core, b.id).await.unwrap(), b);

    let all = rules(&core).await;
    assert_eq!(all.len(), 3);
    let c = &all[2];
    assert_eq!(c.name, "Subject “Invoice”");
    assert_eq!(c.actions, vec![RuleAction::MarkRead]);
    assert_eq!(link_of(&core, c.id).await.unwrap().server_id, "theirsC");

    let state = state(&core).await.unwrap();
    assert_eq!(state.read_only.len(), 1);
    assert_eq!(state.read_only[0].server_id, "forward");
    assert_eq!(state.read_only[0].why, ReadOnlyWhy::Forward);
    assert!(state.last_ok_at > 0);

    let log = log(&core).await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].activity.agent, "Gmail");
    assert_eq!(log[0].activity.tool, "rules-sync");
    assert_eq!(
        log[0].event,
        Some(SyncEvent::Merged {
            email: "ana@example.com".into(),
            from_server: 1,
            from_device: 1,
            same: 1,
        })
    );

    // Where the rules run: all three on Gmail.
    let checked = sync(&core).await;
    assert_eq!(checked.state, ServerRulesState::Runs);
    assert_eq!(checked.on_server, vec![a.id, b.id, c.id]);
    assert!(checked.here.is_empty());
    // Again, nothing changes.
    let before = gmail.count();
    sync(&core).await;
    assert!(
        gmail
            .requests_since(before)
            .iter()
            .all(|(method, _)| method == "GET")
    );
}

#[tokio::test]
async fn an_edit_here_replaces_the_filter() {
    // G3: Gmail filters can't change, so a new one comes, and the old one
    // goes.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    let before = gmail.count();
    put(
        &core,
        MailRule {
            conditions: vec![from("letters.example")],
            ..a.clone()
        },
    )
    .await;
    sync(&core).await;
    let writes = gmail
        .requests_since(before)
        .into_iter()
        .filter(|(method, _)| method != "GET")
        .collect::<Vec<_>>();
    assert_eq!(
        writes,
        vec![
            ("POST".into(), "/gmail/v1/users/me/settings/filters".into()),
            (
                "DELETE".into(),
                "/gmail/v1/users/me/settings/filters/F0".into()
            ),
        ]
    );
    let link = link_of(&core, a.id).await.unwrap();
    assert_eq!(link.server_id, "F1");
    assert_eq!(gmail.filters().len(), 4);
    assert_eq!(
        gmail.like(&link.server).unwrap()["criteria"]["from"],
        "letters.example"
    );
    assert!(log(&core).await.len() == 1, "an edit here is no news");
}

#[tokio::test]
async fn an_edit_in_gmail_changes_the_rule_and_keeps_what_gmail_cant() {
    // G4: Gmail gave the edited filter a new id.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, _, b) = merged(&directory, &gmail).await;
    gmail.remove("theirsB");
    gmail.add(filter(
        "edited",
        json!({ "from": "invoices@shop.example" }),
        json!({ "addLabelIds": ["Label_1"], "removeLabelIds": ["INBOX"] }),
    ));
    let before = gmail.count();
    sync(&core).await;
    let changed = get(&core, b.id).await.unwrap();
    assert_eq!(
        changed,
        MailRule {
            conditions: vec![condition(
                RuleField::From,
                RuleOp::Is,
                "invoices@shop.example"
            )],
            ..b.clone()
        }
    );
    assert_eq!(link_of(&core, b.id).await.unwrap().server_id, "edited");
    assert!(
        gmail
            .requests_since(before)
            .iter()
            .all(|(method, _)| method == "GET")
    );
    let entry = &log(&core).await[0];
    assert_eq!(
        entry.event,
        Some(SyncEvent::Changed {
            name: "Bills".into()
        })
    );
    assert!(entry.activity.undoable);
    // After the user changes the rule, undo would find nothing to take back.
    core.save_mail_rule(MailRule {
        name: "Shop bills".into(),
        ..changed.clone()
    })
    .await
    .unwrap();
    assert!(!log(&core).await[0].activity.undoable);
    core.save_mail_rule(changed).await.unwrap();
    assert!(log(&core).await[0].activity.undoable);
    // A newer version of the app wrote the change another way.
    core.db
        .write(|conn| {
            conn.execute(
                "UPDATE app_settings SET value = '{}' WHERE key GLOB 'agent-undo:*'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(!log(&core).await[0].activity.undoable);
}

#[tokio::test]
async fn a_delete_in_gmail_deletes_the_rule_until_undo() {
    // G5.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, _, b) = merged(&directory, &gmail).await;
    gmail.remove("theirsB");
    sync(&core).await;
    assert_eq!(get(&core, b.id).await, None);
    assert_eq!(link_of(&core, b.id).await, None);
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::Deleted {
            name: "Bills".into()
        })
    );
    // Undo puts the rule back, and a pass makes its filter again.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    assert_eq!(get(&core, b.id).await, Some(b.clone()));
    until("the filter came back", || {
        gmail.like(&b_filter("")).is_some()
    })
    .await;
    assert_eq!(gmail.filters().len(), 4);
}

#[tokio::test]
async fn a_delete_here_deletes_the_filter_also_after_a_failure() {
    // G6.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, b) = merged(&directory, &gmail).await;
    core.db
        .write(move |conn| repo::rules::delete(conn, a.id))
        .await
        .unwrap();
    let before = gmail.count();
    sync(&core).await;
    assert!(gmail.requests_since(before).contains(&(
        "DELETE".into(),
        "/gmail/v1/users/me/settings/filters/F0".into()
    )));
    assert!(!gmail.ids().contains(&"F0".to_owned()));
    assert_eq!(link_of(&core, a.id).await, None);

    // Gmail fails the delete: the next pass sends it again.
    core.db
        .write(move |conn| repo::rules::delete(conn, b.id))
        .await
        .unwrap();
    gmail.set(FAILS_DELETE);
    assert!(try_sync(&core).await.is_err());
    assert!(gmail.ids().contains(&"theirsB".to_owned()));
    assert_eq!(
        state(&core).await.unwrap().doomed,
        vec!["theirsB".to_owned()]
    );
    gmail.set(WORKS);
    sync(&core).await;
    assert!(!gmail.ids().contains(&"theirsB".to_owned()));
    assert!(state(&core).await.unwrap().doomed.is_empty());
    // Deletes here are the user's own act, and no news.
    assert_eq!(log(&core).await.len(), 1);
}

#[tokio::test]
async fn an_edit_here_after_the_last_list_wins_a_conflict() {
    // G7. A guess of the pairing doesn't replace a filter (M3): Gmail's
    // edit keeps the id here.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    // Gmail's edit: from news.example to digest.example.
    gmail.remove("F0");
    let theirs = filter(
        "F0",
        json!({ "from": "digest.example" }),
        json!({ "removeLabelIds": ["INBOX"] }),
    );
    gmail.add(theirs.clone());
    tokio::time::sleep(Duration::from_millis(5)).await;
    let ours = put(
        &core,
        MailRule {
            conditions: vec![from("letters.example")],
            ..a.clone()
        },
    )
    .await;
    sync(&core).await;
    assert_eq!(get(&core, a.id).await, Some(ours.clone()));
    assert!(gmail.like(&theirs).is_none());
    let link = link_of(&core, a.id).await.unwrap();
    assert_eq!(
        gmail.like(&link.server).unwrap()["criteria"]["from"],
        "letters.example"
    );
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::LocalNewer { name: "A".into() })
    );

    // Undo puts Gmail's version on the rule, and a pass gives it to Gmail.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    assert_eq!(
        get(&core, a.id).await.unwrap().conditions,
        vec![from("digest.example")]
    );
    until("Gmail's version came back", || {
        gmail.like(&theirs).is_some()
    })
    .await;
}

#[tokio::test]
async fn an_edit_here_before_the_last_list_loses_a_conflict() {
    // G8: the edit didn't reach Gmail, then Gmail changed the filter.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    let ours = put(
        &core,
        MailRule {
            conditions: vec![from("letters.example")],
            ..a.clone()
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    gmail.set(FAILS_CREATE);
    assert!(try_sync(&core).await.is_err());
    gmail.set(WORKS);
    gmail.remove("F0");
    gmail.add(filter(
        "theirsA",
        json!({ "from": "digest.example" }),
        json!({ "removeLabelIds": ["INBOX"] }),
    ));
    let before = gmail.count();
    sync(&core).await;
    assert_eq!(
        get(&core, a.id).await.unwrap(),
        MailRule {
            conditions: vec![from("digest.example")],
            ..a.clone()
        }
    );
    assert!(
        gmail
            .requests_since(before)
            .iter()
            .all(|(method, _)| method == "GET")
    );
    assert_eq!(link_of(&core, a.id).await.unwrap().server_id, "theirsA");
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::ServerNewer { name: "A".into() })
    );
    // Undo gives the edit here back.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    assert_eq!(get(&core, a.id).await, Some(ours));
}

#[tokio::test]
async fn a_filter_made_without_an_answer_is_linked_once() {
    // G9.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    let (a, _) = a_and_b();
    let a = put(&core, a).await;
    gmail.set(LOSES);
    assert!(try_sync(&core).await.is_err());
    assert_eq!(gmail.filters().len(), 1);
    assert!(state(&core).await.unwrap().pending.is_some());
    let before = gmail.count();
    sync(&core).await;
    assert!(
        gmail
            .requests_since(before)
            .iter()
            .all(|(method, _)| method == "GET")
    );
    assert_eq!(gmail.filters().len(), 1);
    assert_eq!(link_of(&core, a.id).await.unwrap().server_id, "F0");
    assert_eq!(state(&core).await.unwrap().pending, None);
    // The edit cut short after its new filter replaces the old one.
    put(
        &core,
        MailRule {
            conditions: vec![from("letters.example")],
            ..a.clone()
        },
    )
    .await;
    gmail.set(LOSES);
    assert!(try_sync(&core).await.is_err());
    assert_eq!(gmail.ids(), vec!["F0".to_owned(), "F1".to_owned()]);
    sync(&core).await;
    assert_eq!(gmail.ids(), vec!["F1".to_owned()]);
    assert_eq!(link_of(&core, a.id).await.unwrap().server_id, "F1");
}

#[tokio::test]
async fn rule_changes_of_agents_reach_gmail() {
    // G10: through `rules_changed()`, as the MCP tools make them.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    let (a, _) = a_and_b();
    let (saved, _) = core.save_agent_rule(a, None).await.unwrap().unwrap();
    until("the agent's rule reached Gmail", || {
        gmail.filters().len() == 1
    })
    .await;
    for _ in 0..600 {
        if link_of(&core, saved.id).await.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(link_of(&core, saved.id).await.is_some());
    core.delete_agent_rule(saved).await.unwrap().unwrap();
    until("the agent's delete reached Gmail", || {
        gmail.filters().is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_filter_that_gmail_has_already_is_linked_or_refused() {
    // G11.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, _, b) = merged(&directory, &gmail).await;
    // The user's: another device made it just before the app.
    let e = put(
        &core,
        rule(
            "Taxes",
            vec![from("tax.example")],
            vec![RuleAction::Label { label: 8 }],
        ),
    )
    .await;
    gmail.set(RACES);
    sync(&core).await;
    assert_eq!(link_of(&core, e.id).await.unwrap().server_id, "raced");
    assert_eq!(gmail.filters().len(), 5);

    // Another synced rule's: the save is refused.
    let twin = MailRule {
        name: "Shop".into(),
        actions: vec![RuleAction::Move { folder: 5 }],
        ..b.clone()
    };
    let twin = MailRule { id: 0, ..twin };
    let refused = core.save_mail_rule(twin.clone()).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("Gmail already has a filter that does this: rule “Bills”"),
        "{refused}"
    );
    assert!(core.save_agent_rule(twin.clone(), None).await.is_err());
    // Its matches in the Inbox show all the same.
    core.mail_rule_matches(twin).await.unwrap();
    // A rule off, or of another account, can.
    let off = MailRule {
        id: 0,
        enabled: false,
        ..b.clone()
    };
    core.save_mail_rule(off).await.unwrap();
}

#[tokio::test]
async fn a_rule_turned_off_leaves_gmail() {
    // G12.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    core.db
        .write(move |conn| repo::rules::set_enabled(conn, a.id, false, now_ms()))
        .await
        .unwrap();
    let checked = sync(&core).await;
    assert!(!gmail.ids().contains(&"F0".to_owned()));
    let off = get(&core, a.id).await.unwrap();
    assert!(!off.enabled);
    assert!(!checked.on_server.contains(&a.id));
    // On again, it gets a new filter.
    core.db
        .write(move |conn| repo::rules::set_enabled(conn, a.id, true, now_ms()))
        .await
        .unwrap();
    sync(&core).await;
    assert_eq!(link_of(&core, a.id).await.unwrap().server_id, "F1");
    assert!(gmail.ids().contains(&"F1".to_owned()));
}

#[tokio::test]
async fn an_edit_that_gmail_cant_run_takes_the_filter_away() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    put(
        &core,
        MailRule {
            conditions: vec![condition(RuleField::Header, RuleOp::Contains, "x")],
            ..a.clone()
        },
    )
    .await;
    let checked = sync(&core).await;
    assert!(!gmail.ids().contains(&"F0".to_owned()));
    assert!(get(&core, a.id).await.is_some());
    assert!(checked.here.contains(&RuleHere {
        rule_id: a.id,
        why: RuleHereWhy::Field,
    }));
    assert_eq!(
        log(&core).await[0].event,
        Some(SyncEvent::Removed {
            name: "A".into(),
            why: RuleHereWhy::Field,
        })
    );
}

#[tokio::test]
async fn an_edit_that_gmail_cant_run_keeps_gmails_edit_in_the_log() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    gmail.remove("F0");
    gmail.add(a_from_digest("F0"));
    put(
        &core,
        MailRule {
            conditions: vec![condition(RuleField::Header, RuleOp::Contains, "x")],
            ..a.clone()
        },
    )
    .await;
    sync(&core).await;
    assert!(!gmail.ids().contains(&"F0".to_owned()));
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::Removed {
            name: "A".into(),
            why: RuleHereWhy::Field,
        })
    );
    // Undo gives Gmail's version back, and a pass makes its filter.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    let back = get(&core, a.id).await.unwrap();
    assert_eq!(back.conditions, vec![from("digest.example")]);
    until("Gmail's version came back", || {
        gmail.like(&a_from_digest("")).is_some()
    })
    .await;
}

#[tokio::test]
async fn a_pass_writes_at_most_fifty_times() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    core.db
        .write(|conn| {
            for at in 0..55 {
                let rule = rule(
                    &format!("Rule {at}"),
                    vec![from(&format!("sender{at}.example"))],
                    vec![RuleAction::MarkRead],
                );
                repo::rules::save(conn, &rule, now_ms())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let checked = sync(&core).await;
    assert_eq!(gmail.filters().len(), MOST_WRITES);
    assert_eq!(checked.on_server.len(), MOST_WRITES);
    // The rest wait for their write, with no reason to stay here.
    assert!(checked.here.is_empty());
    let checked = sync(&core).await;
    assert_eq!(gmail.filters().len(), 55);
    assert_eq!(checked.on_server.len(), 55);
}

#[tokio::test]
async fn the_first_sync_takes_over_the_filters_of_the_one_way_push() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    // Not over 20 KB, which the push made as smaller than 20,481 bytes.
    let small = put(
        &core,
        rule(
            "Small",
            vec![RuleCondition {
                negate: true,
                ..condition(RuleField::Size, RuleOp::Over, "20")
            }],
            vec![RuleAction::Star],
        ),
    )
    .await;
    gmail.add(filter(
        "old1",
        json!({ "size": 20_481, "sizeComparison": "smaller" }),
        json!({ "addLabelIds": ["STARRED"] }),
    ));
    // From a rule that is gone.
    gmail.add(filter(
        "old2",
        json!({ "size": 1_024_000, "sizeComparison": "larger" }),
        json!({ "addLabelIds": ["STARRED"] }),
    ));
    core.db
        .write(|conn| {
            repo::server_rules::set_mirror(
                conn,
                1,
                &Mirror {
                    allowed: true,
                    ids: vec!["old1".into(), "old2".into()],
                    wanted: Some("w".into()),
                    kept: Some("k".into()),
                    ..Mirror::default()
                },
            )
        })
        .await
        .unwrap();
    sync(&core).await;
    // The rule's own filter took the place of the push's.
    let ids = gmail.ids();
    assert!(!ids.contains(&"old1".to_owned()));
    assert!(ids.contains(&"old2".to_owned()));
    let link = link_of(&core, small.id).await.unwrap();
    assert_eq!(
        gmail.like(&link.server).unwrap()["criteria"]["query"],
        "-larger:20480"
    );
    // The other is a rule now, and the server keeps running it.
    let all = rules(&core).await;
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].name, "Size over 1,000 KB");
    assert_eq!(link_of(&core, all[1].id).await.unwrap().server_id, "old2");
    let mirror = core
        .db
        .read(|conn| repo::server_rules::mirror(conn, 1))
        .await
        .unwrap();
    assert_eq!(
        mirror,
        Mirror {
            allowed: true,
            ..Mirror::default()
        }
    );
}

#[tokio::test]
async fn the_sync_on_demand_reads_gmail_now() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, ..) = merged(&directory, &gmail).await;
    gmail.add(filter(
        "new",
        json!({ "subject": "Receipt" }),
        json!({ "addLabelIds": ["STARRED"] }),
    ));
    let synced = core.refresh_synced_rules(Some(1)).await.unwrap();
    assert_eq!(synced.len(), 1);
    let all = rules(&core).await;
    assert_eq!(all.last().unwrap().name, "Subject “Receipt”");
    assert_eq!(
        log(&core).await[0].event,
        Some(SyncEvent::Added {
            name: "Subject “Receipt”".into()
        })
    );
    // With the sync off, nothing.
    core.db
        .write(|conn| {
            let mut settings = repo::settings::get(conn)?;
            settings.rules_sync_gmail = false;
            repo::settings::set(conn, &settings)
        })
        .await
        .unwrap();
    assert!(core.refresh_synced_rules(None).await.unwrap().is_empty());
}

#[tokio::test]
async fn settings_hears_of_each_pass_also_when_the_rules_run_where_they_did() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    let mut events = core.bus.subscribe();
    let mut told = || {
        let mut told = false;
        while let Ok(event) = events.try_recv() {
            told |= matches!(event, CoreEvent::ServerRulesChanged { account_id: 1 });
        }
        told
    };
    let place = async || {
        let views = core.rule_sync_view().await.unwrap();
        let found = views[0].rules.iter().find(|rule| rule.rule_id == a.id);
        found.unwrap().place
    };
    let edit = |value: &str| MailRule {
        conditions: vec![from(value)],
        ..a.clone()
    };

    // An edit here that Gmail takes: the rule waits no longer.
    put(&core, edit("letters.example")).await;
    assert_eq!(place().await, view::SyncPlace::Changed);
    told();
    sync(&core).await;
    assert_eq!(place().await, view::SyncPlace::Synced);
    assert!(told());

    // A new filter that rules can't express.
    gmail.add(a_forwards("fwd"));
    sync(&core).await;
    assert!(read_only_ids(&core).await.contains(&"fwd".to_owned()));
    assert!(told());

    // A pass that a write stops after it changed the state.
    gmail.set(FAILS_CREATE);
    put(&core, edit("digest.example")).await;
    assert!(try_sync(&core).await.is_err());
    told();
    gmail.remove("fwd");
    assert!(try_sync(&core).await.is_err(), "it fails as before");
    assert!(!read_only_ids(&core).await.contains(&"fwd".to_owned()));
    assert!(told());
}

#[tokio::test]
async fn the_log_of_agents_leaves_the_sync_out_and_its_clear_keeps_it() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    gmail.remove("F0");
    sync(&core).await;
    assert_eq!(get(&core, a.id).await, None);
    let kept = log(&core).await;
    assert!(kept[0].activity.undoable);
    assert!(core.agent_activity(20).await.unwrap().is_empty());
    core.clear_agent_activity().await.unwrap();
    assert_eq!(log(&core).await, kept);
    assert!(core.undo_agent_activity(kept[0].activity.id).await.unwrap());
    assert!(get(&core, a.id).await.is_some());
}

/// Gmail's filter `id` for A, as the user changed it in Gmail: it also
/// forwards, which rules can't do.
fn a_forwards(id: &str) -> Value {
    filter(
        id,
        json!({ "from": "news.example" }),
        json!({ "removeLabelIds": ["INBOX"], "forward": "sam@work.example" }),
    )
}

/// Gmail's filter `id` for A, as the user changed it in Gmail: from
/// digest.example.
fn a_from_digest(id: &str) -> Value {
    filter(
        id,
        json!({ "from": "digest.example" }),
        json!({ "removeLabelIds": ["INBOX"] }),
    )
}

async fn read_only_ids(core: &Core) -> Vec<String> {
    state(core)
        .await
        .unwrap()
        .read_only
        .into_iter()
        .map(|item| item.server_id)
        .collect()
}

#[tokio::test]
async fn a_gmail_edit_that_rules_cant_express_stays_on_gmail() {
    // Against a newer edit here: the edit gets a filter of its own.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, b) = merged(&directory, &gmail).await;
    gmail.remove("F0");
    gmail.add(a_forwards("fwdA"));
    tokio::time::sleep(Duration::from_millis(5)).await;
    let ours = put(
        &core,
        MailRule {
            conditions: vec![from("letters.example")],
            ..a.clone()
        },
    )
    .await;
    sync(&core).await;
    assert!(gmail.ids().contains(&"fwdA".to_owned()));
    assert!(read_only_ids(&core).await.contains(&"fwdA".to_owned()));
    assert_eq!(get(&core, a.id).await, Some(ours));
    let link = link_of(&core, a.id).await.unwrap();
    assert_eq!(
        gmail.like(&link.server).unwrap()["criteria"]["from"],
        "letters.example"
    );
    assert_eq!(
        log(&core).await[0].event,
        Some(SyncEvent::LocalNewer { name: "A".into() })
    );

    // Against a delete here: the filter stays, read-only.
    gmail.remove("theirsB");
    gmail.add(filter(
        "theirsB",
        json!({ "from": "billing@shop.example" }),
        json!({ "forward": "sam@work.example" }),
    ));
    core.db
        .write(move |conn| repo::rules::delete(conn, b.id))
        .await
        .unwrap();
    sync(&core).await;
    assert!(gmail.ids().contains(&"theirsB".to_owned()));
    assert!(read_only_ids(&core).await.contains(&"theirsB".to_owned()));
    assert!(state(&core).await.unwrap().doomed.is_empty());

    // With no edit here: the rule goes, until undo.
    let (core, a) = {
        let directory = tempfile::tempdir().unwrap();
        let gmail = Gmail::start().await;
        let (core, a, _) = merged(&directory, &gmail).await;
        gmail.remove("F0");
        gmail.add(a_forwards("F0"));
        sync(&core).await;
        assert!(gmail.ids().contains(&"F0".to_owned()));
        assert!(read_only_ids(&core).await.contains(&"F0".to_owned()));
        (core, a)
    };
    assert_eq!(get(&core, a.id).await, None);
    assert_eq!(
        log(&core).await[0].event,
        Some(SyncEvent::NowReadOnly {
            name: "A".into(),
            why: ReadOnlyWhy::Forward,
        })
    );
}

#[tokio::test]
async fn a_rule_turned_off_keeps_gmails_edit_in_the_log() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    gmail.remove("F0");
    gmail.add(a_from_digest("F0"));
    core.db
        .write(move |conn| repo::rules::set_enabled(conn, a.id, false, now_ms()))
        .await
        .unwrap();
    sync(&core).await;
    assert!(!gmail.ids().contains(&"F0".to_owned()));
    let off = get(&core, a.id).await.unwrap();
    assert!(!off.enabled);
    assert_eq!(off.conditions, a.conditions);
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::LocalNewer { name: "A".into() })
    );
    // Undo gives Gmail's version back, on, and a pass makes its filter.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    let back = get(&core, a.id).await.unwrap();
    assert!(back.enabled);
    assert_eq!(back.conditions, vec![from("digest.example")]);
    until("Gmail's version came back", || {
        gmail.like(&a_from_digest("")).is_some()
    })
    .await;
}

#[tokio::test]
async fn undo_doesnt_turn_a_twin_on() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    gmail.remove("F0");
    gmail.add(a_from_digest("F0"));
    core.db
        .write(move |conn| repo::rules::set_enabled(conn, a.id, false, now_ms()))
        .await
        .unwrap();
    sync(&core).await;
    let entry = log(&core).await.remove(0);
    // Another rule takes the filter of Gmail's version.
    let digest = put(
        &core,
        rule(
            "Digest",
            vec![from("digest.example")],
            vec![RuleAction::Archive],
        ),
    )
    .await;
    sync(&core).await;
    assert!(link_of(&core, digest.id).await.is_some());
    let refused = core
        .undo_agent_activity(entry.activity.id)
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("Gmail already has a filter that does this: rule “Digest”"),
        "{refused}"
    );
    assert!(!get(&core, a.id).await.unwrap().enabled);
}

#[tokio::test]
async fn an_edit_here_keeps_a_rule_that_gmail_deleted() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, _, b) = merged(&directory, &gmail).await;
    gmail.remove("theirsB");
    tokio::time::sleep(Duration::from_millis(5)).await;
    let ours = put(
        &core,
        MailRule {
            conditions: vec![condition(
                RuleField::From,
                RuleOp::Is,
                "invoices@shop.example",
            )],
            ..b.clone()
        },
    )
    .await;
    sync(&core).await;
    assert_eq!(get(&core, b.id).await, Some(ours));
    let link = link_of(&core, b.id).await.unwrap();
    let made = gmail.like(&link.server).unwrap();
    assert_eq!(made["criteria"]["from"], "invoices@shop.example");
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::KeptHere {
            name: "Bills".into()
        })
    );
    // Undo deletes the rule, and a pass its filter.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    assert_eq!(get(&core, b.id).await, None);
    until("the filter went", || gmail.like(&made).is_none()).await;
}

#[tokio::test]
async fn a_delete_here_wins_over_a_gmail_edit_until_undo() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    // Gmail gave the edit a new id, with the same criteria.
    gmail.remove("F0");
    let theirs = filter(
        "starred",
        json!({ "from": "news.example" }),
        json!({ "addLabelIds": ["STARRED"], "removeLabelIds": ["INBOX"] }),
    );
    gmail.add(theirs.clone());
    core.db
        .write(move |conn| repo::rules::delete(conn, a.id))
        .await
        .unwrap();
    sync(&core).await;
    assert!(gmail.like(&theirs).is_none());
    assert_eq!(rules(&core).await.len(), 2);
    let entry = log(&core).await.remove(0);
    assert_eq!(
        entry.event,
        Some(SyncEvent::ChangedThenDeleted { name: "A".into() })
    );
    // Undo restores Gmail's version, and a pass gives it to Gmail.
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    let back = get(&core, a.id).await.unwrap();
    assert_eq!(back.actions, vec![RuleAction::Archive, RuleAction::Star]);
    until("Gmail's version came back", || {
        gmail.like(&theirs).is_some()
    })
    .await;
}

#[tokio::test]
async fn a_rule_whose_filter_goes_doesnt_pair_with_an_unrelated_filter() {
    for case in ["deleted", "off", "can't run", "edited"] {
        let directory = tempfile::tempdir().unwrap();
        let gmail = Gmail::start().await;
        let (core, a, _) = merged(&directory, &gmail).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        // A change here that doesn't reach Gmail, and Gmail loses A's filter
        // and gets another, with the same action.
        if case == "deleted" {
            core.db
                .write(move |conn| repo::rules::delete(conn, a.id))
                .await
                .unwrap();
        } else {
            let off = case == "off";
            let changed = MailRule {
                enabled: !off,
                conditions: match case {
                    "off" => a.conditions.clone(),
                    "edited" => vec![from("letters.example")],
                    _ => vec![condition(RuleField::Header, RuleOp::Contains, "x")],
                },
                ..a.clone()
            };
            put(&core, changed).await;
        }
        gmail.remove("F0");
        gmail.add(filter(
            "other",
            json!({ "subject": "Receipt" }),
            json!({ "removeLabelIds": ["INBOX"] }),
        ));
        sync(&core).await;
        assert!(gmail.ids().contains(&"other".to_owned()), "{case}");
        assert_eq!(
            log(&core).await[0].event,
            Some(SyncEvent::Added {
                name: "Subject “Receipt”".into()
            }),
            "{case}"
        );
    }
}

#[tokio::test]
async fn a_rule_that_gmail_cant_run_without_an_edit_keeps_its_filter() {
    // B's label went, and Gmail kept the filter as it was, or gave it a new
    // id without the label.
    for edited in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let gmail = Gmail::start().await;
        let (core, _, b) = merged(&directory, &gmail).await;
        core.db
            .write(|conn| {
                conn.execute_batch(
                    "DELETE FROM gmail_labels WHERE provider_id = 'Label_1';
                     DELETE FROM folders WHERE id = 5;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let theirs = filter(
            "noLabel",
            json!({ "from": "billing@shop.example" }),
            json!({ "removeLabelIds": ["INBOX"] }),
        );
        if edited {
            gmail.remove("theirsB");
            gmail.add(theirs.clone());
        }
        sync(&core).await;
        sync(&core).await;
        let kept = if edited { "noLabel" } else { "theirsB" };
        assert!(gmail.ids().contains(&kept.to_owned()), "{edited}");
        assert_eq!(link_of(&core, b.id).await.unwrap().server_id, kept);
        let rule = get(&core, b.id).await.unwrap();
        if edited {
            assert_eq!(rule.actions[0], RuleAction::Archive);
            assert_eq!(
                log(&core).await[0].event,
                Some(SyncEvent::Changed {
                    name: "Bills".into()
                })
            );
        } else {
            assert_eq!(rule, b);
            assert_eq!(log(&core).await.len(), 1, "no news");
        }
    }
}

#[tokio::test]
async fn rules_changed_here_can_swap_or_hand_over_their_filters() {
    for swap in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let gmail = Gmail::start().await;
        let (core, a, b) = merged(&directory, &gmail).await;
        // A makes B's filter now, and B makes A's or a new one.
        let b_now = MailRule {
            conditions: if swap {
                a.conditions.clone()
            } else {
                vec![from("invoices.example")]
            },
            actions: if swap {
                a.actions.clone()
            } else {
                b.actions.clone()
            },
            ..b.clone()
        };
        put(&core, b_now).await;
        put(
            &core,
            MailRule {
                conditions: b.conditions.clone(),
                actions: b.actions.clone(),
                ..a.clone()
            },
        )
        .await;
        let before = gmail.count();
        let checked = sync(&core).await;
        assert!(checked.here.is_empty(), "{swap}: {:?}", checked.here);
        assert_eq!(link_of(&core, a.id).await.unwrap().server_id, "theirsB");
        let b_link = link_of(&core, b.id).await.unwrap();
        let writes = gmail
            .requests_since(before)
            .into_iter()
            .filter(|(method, _)| method != "GET")
            .collect::<Vec<_>>();
        if swap {
            assert_eq!(b_link.server_id, "F0");
            assert!(writes.is_empty(), "{writes:?}");
        } else {
            assert_eq!(
                gmail.like(&b_link.server).unwrap()["criteria"]["from"],
                "invoices.example"
            );
            assert!(!gmail.ids().contains(&"F0".to_owned()));
            assert_eq!(writes.len(), 2, "{writes:?}");
        }
        assert_eq!(gmail.filters().len(), 4, "{swap}");
        // The next pass has nothing to do.
        let before = gmail.count();
        sync(&core).await;
        assert!(
            gmail
                .requests_since(before)
                .iter()
                .all(|(method, _)| method == "GET")
        );
        assert_eq!(rules(&core).await.len(), 3);
    }
}

#[tokio::test]
async fn a_linked_rule_that_becomes_a_twin_lets_its_filter_go() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, b) = merged(&directory, &gmail).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    // A changes here, and B's filter in Gmail, to the same filter.
    put(
        &core,
        MailRule {
            conditions: vec![from("letters.example")],
            ..a.clone()
        },
    )
    .await;
    gmail.remove("theirsB");
    gmail.add(filter(
        "letters",
        json!({ "from": "letters.example" }),
        json!({ "removeLabelIds": ["INBOX"] }),
    ));
    let checked = sync(&core).await;
    assert!(checked.here.contains(&RuleHere {
        rule_id: a.id,
        why: RuleHereWhy::Twin,
    }));
    assert_eq!(link_of(&core, b.id).await.unwrap().server_id, "letters");
    assert!(link_of(&core, a.id).await.is_none());
    assert!(!gmail.ids().contains(&"F0".to_owned()));
    let checked = sync(&core).await;
    assert!(checked.here.contains(&RuleHere {
        rule_id: a.id,
        why: RuleHereWhy::Twin,
    }));
    assert_eq!(rules(&core).await.len(), 3);
    assert_eq!(gmail.filters().len(), 3);
}

#[tokio::test]
async fn undo_of_a_delete_doesnt_bring_back_a_twin() {
    // A, and the rule of theirsC, which has the highest id: a new rule can
    // get it.
    for victim in ["F0", "theirsC"] {
        let directory = tempfile::tempdir().unwrap();
        let gmail = Gmail::start().await;
        let (core, ..) = merged(&directory, &gmail).await;
        let id = state(&core)
            .await
            .unwrap()
            .links
            .into_iter()
            .find(|link| link.server_id == victim)
            .unwrap()
            .rule_id;
        let gone = get(&core, id).await.unwrap();
        gmail.remove(victim);
        sync(&core).await;
        let entry = log(&core).await.remove(0);
        assert!(matches!(entry.event, Some(SyncEvent::Deleted { .. })));
        let again = put(
            &core,
            MailRule {
                id: 0,
                name: "Again".into(),
                ..gone.clone()
            },
        )
        .await;
        sync(&core).await;
        assert!(link_of(&core, again.id).await.is_some(), "{victim}");
        let refused = core
            .undo_agent_activity(entry.activity.id)
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("Gmail already has a filter that does this: rule “Again”"),
            "{victim}: {refused}"
        );
        assert_eq!(rules(&core).await.len(), 3, "{victim}");
    }
}

#[tokio::test]
async fn a_rule_stays_here_when_gmail_has_a_thousand_filters() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    for at in 0..merge::MOST_FILTERS {
        gmail.add(filter(
            &format!("fwd{at}"),
            json!({ "from": format!("sender{at}.example") }),
            json!({ "forward": "sam@work.example" }),
        ));
    }
    let (a, _) = a_and_b();
    let a = put(&core, a).await;
    let checked = sync(&core).await;
    assert_eq!(gmail.filters().len(), merge::MOST_FILTERS);
    assert_eq!(
        checked.here,
        vec![RuleHere {
            rule_id: a.id,
            why: RuleHereWhy::Limit,
        }]
    );
}

#[tokio::test]
async fn a_twin_left_here_can_change_but_not_turn_on() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    // The same filter as A, saved before the check.
    let twin = put(
        &core,
        MailRule {
            id: 0,
            name: "News".into(),
            ..a.clone()
        },
    )
    .await;
    let checked = sync(&core).await;
    assert!(checked.here.contains(&RuleHere {
        rule_id: twin.id,
        why: RuleHereWhy::Twin,
    }));
    // What stays on this device can change.
    let renamed = MailRule {
        name: "Newsletters".into(),
        stop: true,
        ..twin.clone()
    };
    let renamed = core.save_mail_rule(renamed).await.unwrap();
    let (renamed, _) = core
        .save_agent_rule(
            MailRule {
                name: "Letters".into(),
                ..renamed.clone()
            },
            Some(renamed),
        )
        .await
        .unwrap()
        .unwrap();
    // Off, it can't come on again.
    core.set_mail_rule_enabled(twin.id, false).await.unwrap();
    let refused = core.set_mail_rule_enabled(twin.id, true).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("Gmail already has a filter that does this: rule “A”"),
        "{refused}"
    );
    let off = get(&core, twin.id).await.unwrap();
    assert!(!off.enabled);
    assert!(
        core.save_agent_rule(
            MailRule {
                enabled: true,
                ..off.clone()
            },
            Some(off),
        )
        .await
        .is_err()
    );
    assert_eq!(renamed.name, "Letters");
}

#[tokio::test]
async fn a_pass_counts_both_writes_of_a_replaced_filter() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    let made = core
        .db
        .write(|conn| {
            (0..31)
                .map(|at| {
                    let rule = rule(
                        &format!("Rule {at}"),
                        vec![from(&format!("sender{at}.example"))],
                        vec![RuleAction::MarkRead],
                    );
                    repo::rules::save(conn, &rule, now_ms())
                })
                .collect::<Result<Vec<_>>>()
        })
        .await
        .unwrap();
    sync(&core).await;
    // A delete first, so that the plan starts with one write: then a limit
    // check for each write alone would give 51.
    let (gone, made) = made.split_first().unwrap();
    let gone = gone.id;
    core.db
        .write(move |conn| repo::rules::delete(conn, gone))
        .await
        .unwrap();
    for rule in made {
        put(
            &core,
            MailRule {
                actions: vec![RuleAction::Star],
                ..rule.clone()
            },
        )
        .await;
    }
    let before = gmail.count();
    sync(&core).await;
    let writes = gmail
        .requests_since(before)
        .iter()
        .filter(|(method, _)| method != "GET")
        .count();
    assert_eq!(writes, MOST_WRITES - 1);
    sync(&core).await;
    assert_eq!(gmail.filters().len(), 30);
    assert!(
        gmail
            .filters()
            .iter()
            .all(|filter| filter["action"]["addLabelIds"] == json!(["STARRED"]))
    );
}

#[tokio::test]
async fn a_filter_that_gmail_refuses_doesnt_hold_up_the_rest() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    let (a, b) = a_and_b();
    let (a, b) = (put(&core, a).await, put(&core, b).await);
    gmail.set(REFUSES);
    let checked = sync(&core).await;
    assert!(checked.here.contains(&RuleHere {
        rule_id: a.id,
        why: RuleHereWhy::Unsupported,
    }));
    assert!(link_of(&core, b.id).await.is_some());
    // The next pass tries again.
    sync(&core).await;
    assert!(link_of(&core, a.id).await.is_some());
    // A refused edit of a synced rule shows why it doesn't run on Gmail.
    put(
        &core,
        MailRule {
            actions: vec![RuleAction::Star],
            ..get(&core, a.id).await.unwrap()
        },
    )
    .await;
    gmail.set(REFUSES);
    let checked = sync(&core).await;
    assert!(checked.here.contains(&RuleHere {
        rule_id: a.id,
        why: RuleHereWhy::Unsupported,
    }));
    assert!(!checked.on_server.contains(&a.id));
    let checked = sync(&core).await;
    assert!(checked.on_server.contains(&a.id));
}

#[test]
fn a_gone_filter_pairs_with_a_new_one_when_only_one_fits() {
    let item = |from: &str, label: &str| json!({ "criteria": { "from": from }, "action": { "addLabelIds": [label] } });
    // One gone and one new.
    assert_eq!(
        merge::pairs(&[&item("a", "X")], &[item("b", "Y")], &[true]),
        vec![(0, 0)]
    );
    // Else by the same criteria, then the same action.
    let gone = [item("a", "X"), item("b", "Y")];
    let gone = gone.iter().collect::<Vec<_>>();
    assert_eq!(
        merge::pairs(&gone, &[item("c", "Y"), item("a", "Z")], &[true, true]),
        vec![(0, 1), (1, 0)]
    );
    // Two that fit as well: no pair.
    assert!(merge::pairs(&gone, &[item("c", "Y"), item("d", "Y")], &[true, true]).is_empty());
    // Without a guess: only by the same criteria.
    assert!(merge::pairs(&[&item("a", "X")], &[item("b", "Y")], &[false]).is_empty());
    assert!(merge::pairs(&[&item("a", "X")], &[item("b", "X")], &[false]).is_empty());
    assert_eq!(
        merge::pairs(&gone, &[item("c", "Y"), item("a", "Z")], &[false, false]),
        vec![(0, 1)]
    );
}

/// A rule on mail over 5,120 KB, which the one-way push puts on Gmail.
fn big() -> MailRule {
    rule(
        "Big",
        vec![condition(RuleField::Size, RuleOp::Over, "5120")],
        vec![RuleAction::MarkRead],
    )
}

#[tokio::test]
async fn the_switches_are_off_and_cover_the_accounts_of_their_provider() {
    // U5: off by default. The Gmail switch covers the Gmail account, and
    // no account has the Outlook switch.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, false).await;
    let fresh = core
        .db
        .read(|conn| repo::settings::get(conn))
        .await
        .unwrap();
    assert!(!fresh.rules_sync_gmail && !fresh.rules_sync_outlook);
    assert_eq!(
        core.rules_sync_switches().await.unwrap(),
        switch::RulesSyncSwitches {
            gmail: false,
            outlook: false,
            gmail_accounts: vec!["ana@example.com".into()],
            outlook_accounts: Vec::new(),
        }
    );
    assert_eq!(gmail.count(), 0);
}

#[tokio::test]
async fn the_gmail_switch_without_consent_asks_and_calls_nothing() {
    // U6: no permission yet, so the Allow notice shows and Gmail hears
    // nothing.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, false).await;
    core.db
        .write(|conn| repo::server_rules::set_mirror(conn, 1, &Mirror::default()))
        .await
        .unwrap();
    let (a, _) = a_and_b();
    put(&core, a).await;
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].state, ServerRulesState::Allow);
    assert!(core.rules_sync_switches().await.unwrap().gmail);
    assert_eq!(gmail.count(), 0);
    assert_eq!(state(&core).await, None);
}

#[tokio::test]
async fn the_gmail_switch_with_consent_runs_the_first_merge() {
    // U6: the permission is there, so the first merge runs at once.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, false).await;
    let (a, b) = a_and_b();
    let (a, b) = (put(&core, a).await, put(&core, b).await);
    gmail.add(b_filter("theirsB"));
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked[0].state, ServerRulesState::Runs);
    assert_eq!(gmail.filters().len(), 2, "A went to Gmail, B was there");
    assert_eq!(link_of(&core, b.id).await.unwrap().server_id, "theirsB");
    assert!(link_of(&core, a.id).await.is_some());
    assert!(matches!(
        log(&core).await[0].event,
        Some(SyncEvent::Merged { same: 1, .. })
    ));
}

#[tokio::test]
async fn the_gmail_switch_off_calls_nothing_and_keeps_the_rules() {
    // U7: the sync stops with no call to Gmail. The rules and the filters
    // stay, and the one-way push does not ask to put copies there.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, b) = merged(&directory, &gmail).await;
    // First, so that the one-way push could put it on Gmail.
    let big = put(&core, big()).await;
    let first = vec![big.id];
    core.db
        .write(move |conn| repo::rules::reorder(conn, &first))
        .await
        .unwrap();
    sync(&core).await;
    let (filters, before, calls) = (gmail.filters(), rules(&core).await, gmail.count());
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, false)
        .await
        .unwrap();
    assert_eq!(gmail.count(), calls, "no call to Gmail");
    assert_eq!(gmail.filters(), filters);
    assert_eq!(rules(&core).await, before);
    assert!(before.iter().any(|rule| rule.id == a.id));
    assert!(before.iter().any(|rule| rule.id == b.id));
    // The size rule could go to Gmail one way, but nothing asks for it.
    assert_eq!(checked[0].state, ServerRulesState::Runs);
    assert!(checked[0].on_server.is_empty());
    let (mirror, off, kept) = core
        .db
        .read(|conn| {
            Ok((
                repo::server_rules::mirror(conn, 1)?,
                state::is_off(conn, 1)?,
                conn.query_row(
                    "SELECT COUNT(*) FROM app_settings WHERE key = 'rules-sync:1'",
                    [],
                    |row| row.get::<_, i64>(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert!(!mirror.allowed && off);
    assert_eq!(kept, 0, "the state of the sync is gone");
    assert!(!core.rules_sync_switches().await.unwrap().gmail);
    // A later pass of the push still calls nothing and asks nothing.
    assert_eq!(sync(&core).await.state, ServerRulesState::Runs);
    assert_eq!(gmail.count(), calls);
    // Also when a permission comes after the switch-off.
    let late = Mirror {
        allowed: true,
        ..mirror
    };
    core.db
        .write(move |conn| repo::server_rules::set_mirror(conn, 1, &late))
        .await
        .unwrap();
    assert_eq!(sync(&core).await.state, ServerRulesState::Runs);
    assert_eq!(gmail.count(), calls);
    assert_eq!(gmail.filters(), filters);
    // The switch-on drops that permission, so the user allows it again.
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked[0].state, ServerRulesState::Allow);
    assert_eq!(gmail.count(), calls);
    assert!(rules(&core).await.iter().any(|rule| rule.id == big.id));
}

/// Runs a pass, and turns the switch off while Gmail holds a request of it,
/// as `mode` tells. A consent ends after the switch-off, before Gmail
/// answers. Gives what the pass found.
async fn off_during_a_pass(core: &Core, gmail: &Gmail, mode: u8) -> ServerRules {
    gmail.set(mode);
    let (passed, off) = tokio::join!(sync(core), async {
        until("the request", || gmail.mode.load(Ordering::SeqCst) == HELD).await;
        tokio::join!(core.set_rules_sync(SyncProvider::Gmail, false), async {
            while core.rules_sync_switches().await.unwrap().gmail {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            core.db
                .write(|conn| {
                    let late = repo::server_rules::mirror(conn, 1)?;
                    let allowed = Mirror {
                        allowed: true,
                        ..late
                    };
                    repo::server_rules::set_mirror(conn, 1, &allowed)
                })
                .await
                .unwrap();
            gmail.set(WORKS);
        })
        .0
    });
    off.unwrap();
    passed
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switch_off_during_the_list_stops_the_pass() {
    // U7: the pass that waits for the list does not become a first merge.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    // An edit, a delete and a new filter that no pass saw yet.
    let before = rules(&core).await;
    let edited = MailRule {
        conditions: vec![from("updates.example")],
        ..a
    };
    let gone = before[2].id;
    core.db
        .write(move |conn| {
            repo::rules::save(conn, &edited, now_ms())?;
            repo::rules::delete(conn, gone)
        })
        .await
        .unwrap();
    gmail.add(filter(
        "new",
        json!({ "subject": "Receipt" }),
        json!({ "removeLabelIds": ["UNREAD"] }),
    ));
    let (filters, before, logged) = (gmail.filters(), rules(&core).await, log(&core).await);
    let passed = off_during_a_pass(&core, &gmail, HOLDS_LIST).await;
    assert_eq!(passed.state, ServerRulesState::Runs);
    assert_eq!(gmail.filters(), filters);
    assert_eq!(rules(&core).await, before);
    assert_eq!(log(&core).await, logged);
    assert_eq!(state(&core).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switch_off_during_a_write_stops_the_writes_after_it() {
    // U7: Gmail gets the write that was on its way, and no other. The pass
    // does not put its state back.
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, true).await;
    let (a, b) = a_and_b();
    put(&core, a).await;
    put(&core, b).await;
    off_during_a_pass(&core, &gmail, HOLDS_CREATE).await;
    assert_eq!(gmail.filters().len(), 1);
    assert_eq!(rules(&core).await.len(), 2);
    assert_eq!(state(&core).await, None);
    let calls = gmail.count();
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked[0].state, ServerRulesState::Allow);
    assert_eq!(gmail.count(), calls);
    assert_eq!(state(&core).await, None);
}

#[tokio::test]
async fn the_gmail_switch_on_again_forgets_the_mark() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, _, _) = merged(&directory, &gmail).await;
    core.set_rules_sync(SyncProvider::Gmail, false)
        .await
        .unwrap();
    let calls = gmail.count();
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    // The permission went with the switch, so the user allows it again.
    assert_eq!(checked[0].state, ServerRulesState::Allow);
    assert_eq!(gmail.count(), calls);
    let off = core.db.read(|conn| state::is_off(conn, 1)).await.unwrap();
    assert!(!off);
}

// The flows of the switches as a user meets them, from the switch-on to a
// restart (QA of the switches). The steps of the page that call these
// functions have their tests in the app: `src/mail_rules/editor_tests.rs`.

/// Lets the app change the Gmail settings of account `account_id`, as the
/// end of the consent in the browser does, and runs the pass after it, as
/// `Core::allow_rules_on_server` does. The browser step has no stand-in.
async fn consent(core: &Core, account_id: i64) -> ServerRules {
    core.db
        .write(move |conn| {
            let mirror = repo::server_rules::mirror(conn, account_id)?;
            repo::server_rules::set_mirror(
                conn,
                account_id,
                &Mirror {
                    allowed: true,
                    refused: false,
                    ..mirror
                },
            )
        })
        .await
        .unwrap();
    core.put_rules_on_server(account_id, None)
        .await
        .unwrap()
        .unwrap()
}

/// The filter of Invoice in the subject, as the user made it in Gmail.
fn c_filter() -> Value {
    filter(
        "theirsC",
        json!({ "subject": "Invoice" }),
        json!({ "removeLabelIds": ["UNREAD"] }),
    )
}

/// The filter that forwards, which no rule can express.
fn forward_filter() -> Value {
    filter(
        "forward",
        json!({ "from": "boss@work.example" }),
        json!({ "forward": "sam@work.example" }),
    )
}

/// Each filter that Gmail has twice, by what it does.
fn copies(gmail: &Gmail) -> Vec<Value> {
    let forms = gmail
        .filters()
        .iter()
        .map(gmail::canonical)
        .collect::<Vec<_>>();
    forms
        .iter()
        .enumerate()
        .filter(|(at, form)| forms[at + 1..].contains(form))
        .map(|(_, form)| form.clone())
        .collect()
}

/// The names of the rules, in their order.
async fn names(core: &Core) -> Vec<String> {
    rules(core)
        .await
        .into_iter()
        .map(|rule| rule.name)
        .collect()
}

/// Where Settings → Rules shows each rule of account 1, and the server ids
/// of its locked rows, as the page reads them.
async fn page(core: &Core) -> (Vec<(i64, view::SyncPlace)>, Vec<String>) {
    let views = core.rule_sync_view().await.unwrap();
    let Some(view) = views.iter().find(|view| view.account_id == 1) else {
        return (Vec::new(), Vec::new());
    };
    (
        view.rules
            .iter()
            .map(|rule| (rule.rule_id, rule.place))
            .collect(),
        view.read_only
            .iter()
            .map(|item| item.server_id.clone())
            .collect(),
    )
}

#[tokio::test]
async fn qa_the_switch_asks_first_and_the_merge_after_the_consent_keeps_each_rule_once() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let core = core(&directory, &gmail, false).await;
    core.db
        .write(|conn| repo::server_rules::set_mirror(conn, 1, &Mirror::default()))
        .await
        .unwrap();
    let (a, b) = a_and_b();
    let (a, b) = (put(&core, a).await, put(&core, b).await);
    gmail.add(b_filter("theirsB"));
    gmail.add(c_filter());
    gmail.add(forward_filter());
    let (filters, before) = (gmail.filters(), rules(&core).await);

    // The switch goes on, and the account asks for the permission. Gmail
    // hears nothing, also when the page asks for a sync.
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].state, ServerRulesState::Allow);
    let asked = core.refresh_synced_rules(None).await.unwrap();
    assert_eq!(asked[0].state, ServerRulesState::Allow);
    assert_eq!(gmail.count(), 0, "no call before the consent");
    assert_eq!(gmail.filters(), filters);
    assert_eq!(rules(&core).await, before);
    assert_eq!(page(&core).await.1, Vec::<String>::new());

    // After the consent, the first merge: each rule and each filter is
    // there once, and B and its filter are one rule.
    assert_eq!(consent(&core, 1).await.state, ServerRulesState::Runs);
    assert_eq!(names(&core).await, ["A", "Bills", "Subject “Invoice”"]);
    assert_eq!(get(&core, a.id).await.unwrap(), a);
    assert_eq!(get(&core, b.id).await.unwrap(), b);
    assert_eq!(gmail.filters().len(), 4, "A's new filter and the three");
    assert!(copies(&gmail).is_empty(), "{:?}", gmail.filters());
    for kept in &filters {
        assert!(gmail.filters().contains(kept), "{kept} is gone");
    }
    // The filter that forwards is a locked row, and stays on Gmail.
    let (rows, locked) = page(&core).await;
    assert_eq!(locked, ["forward"]);
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|(_, place)| *place == view::SyncPlace::Synced),
        "{rows:?}"
    );
    assert!(matches!(
        log(&core).await[0].event,
        Some(SyncEvent::Merged {
            from_server: 1,
            from_device: 1,
            same: 1,
            ..
        })
    ));
    // A next pass writes nothing.
    let calls = gmail.count();
    sync(&core).await;
    assert!(
        gmail
            .requests_since(calls)
            .iter()
            .all(|(method, _)| method == "GET")
    );
}

/// Waits until the pass that a change in Settings starts has made the
/// filters `done`, and then until a pass on demand has nothing to write.
async fn followed(core: &Core, gmail: &Gmail, what: &str, done: impl Fn(&Gmail) -> bool) {
    until(what, || done(gmail)).await;
    for _ in 0..100 {
        let calls = gmail.count();
        sync(core).await;
        if gmail
            .requests_since(calls)
            .iter()
            .all(|(method, _)| method == "GET")
        {
            return;
        }
    }
    panic!("{what}: the passes never ended");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa_changes_in_settings_reach_gmail_and_changes_in_gmail_show_in_settings() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, b) = merged(&directory, &gmail).await;
    let archive = json!({ "removeLabelIds": ["INBOX"] });
    let like = |gmail: &Gmail, from: &str, action: &Value| {
        gmail
            .like(&json!({ "criteria": { "from": from }, "action": action }))
            .is_some()
    };

    // The user edits A in Settings: its filter follows.
    let a = core
        .save_mail_rule(MailRule {
            conditions: vec![from("updates.example")],
            ..a
        })
        .await
        .unwrap();
    followed(&core, &gmail, "the edit of A", |gmail| {
        like(gmail, "updates.example", &archive) && !like(gmail, "news.example", &archive)
    })
    .await;

    // The user adds D: Gmail gets a filter for it.
    let d = core
        .save_mail_rule(rule(
            "Deals",
            vec![from("deals.example")],
            vec![RuleAction::MarkRead],
        ))
        .await
        .unwrap();
    let read = json!({ "removeLabelIds": ["UNREAD"] });
    followed(&core, &gmail, "the new rule", |gmail| {
        like(gmail, "deals.example", &read)
    })
    .await;
    assert!(link_of(&core, d.id).await.is_some());

    // The user turns D off: its filter goes, and the rule stays, off.
    core.set_mail_rule_enabled(d.id, false).await.unwrap();
    followed(&core, &gmail, "the rule off", |gmail| {
        !like(gmail, "deals.example", &read)
    })
    .await;
    assert!(!get(&core, d.id).await.unwrap().enabled);

    // The user deletes B: its filter goes from Gmail.
    core.delete_mail_rule(b.id).await.unwrap();
    followed(&core, &gmail, "the delete of B", |gmail| {
        !gmail.ids().contains(&"theirsB".to_owned())
    })
    .await;
    assert_eq!(names(&core).await, ["A", "Subject “Invoice”", "Deals"]);

    // In Gmail, the user edits A's filter and deletes the Invoice filter.
    // When the page opens, it asks for a pass, and shows both changes.
    let a_filter = gmail.like(&json!({
        "criteria": { "from": "updates.example" },
        "action": archive,
    }));
    gmail.remove(a_filter.unwrap()["id"].as_str().unwrap());
    gmail.add(filter(
        "editedA",
        json!({ "from": "letters.example" }),
        archive.clone(),
    ));
    gmail.remove("theirsC");
    core.refresh_synced_rules(None).await.unwrap();
    assert_eq!(names(&core).await, ["A", "Deals"]);
    assert_eq!(
        get(&core, a.id).await.unwrap().conditions,
        [from("letters.example")]
    );
    let logged = log(&core).await;
    let events = logged
        .iter()
        .take(2)
        .filter_map(|entry| entry.event.clone())
        .collect::<Vec<_>>();
    assert!(
        events.contains(&SyncEvent::Changed { name: "A".into() }),
        "{events:?}"
    );
    let deleted = SyncEvent::Deleted {
        name: "Subject “Invoice”".into(),
    };
    assert!(events.contains(&deleted), "{events:?}");
    let (rows, locked) = page(&core).await;
    assert_eq!(locked, ["forward"]);
    assert!(rows.iter().any(|(id, _)| *id == a.id));

    // Undo in the list brings the deleted rule back, and Gmail too.
    let entry = logged
        .iter()
        .find(|entry| entry.event.as_ref() == Some(&deleted))
        .unwrap();
    assert!(entry.activity.undoable);
    assert!(core.undo_agent_activity(entry.activity.id).await.unwrap());
    assert_eq!(names(&core).await, ["A", "Subject “Invoice”", "Deals"]);
    followed(&core, &gmail, "the Invoice filter back", |gmail| {
        gmail.like(&c_filter()).is_some()
    })
    .await;
    // The filter that forwards never changed.
    assert!(gmail.filters().contains(&forward_filter()));
    assert!(copies(&gmail).is_empty(), "{:?}", gmail.filters());
}

#[tokio::test]
async fn qa_off_and_on_again_makes_no_second_copy() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, _, _) = merged(&directory, &gmail).await;
    let (filters, before) = (gmail.filters(), rules(&core).await);
    assert_eq!(before.len(), 3);

    // Off: no call, all rules stay on both sides, and no Allow notice.
    let calls = gmail.count();
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, false)
        .await
        .unwrap();
    assert_ne!(checked[0].state, ServerRulesState::Allow);
    assert_eq!(sync(&core).await.state, ServerRulesState::Runs);
    assert_eq!(
        core.refresh_synced_rules(None).await.unwrap(),
        Vec::<ServerRules>::new()
    );
    assert_eq!(gmail.count(), calls, "no call while off");
    assert_eq!(gmail.filters(), filters);
    assert_eq!(rules(&core).await, before);
    assert_eq!(page(&core).await, (Vec::new(), Vec::new()));

    // On again: it asks for the permission again, with no call.
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked[0].state, ServerRulesState::Allow);
    assert_eq!(gmail.count(), calls);

    // The merge after the consent makes no second copy.
    assert_eq!(consent(&core, 1).await.state, ServerRulesState::Runs);
    assert_eq!(rules(&core).await, before);
    assert_eq!(gmail.filters(), filters);
    let (rows, locked) = page(&core).await;
    assert_eq!(locked, ["forward"]);
    assert_eq!(rows.len(), 3);
    assert!(matches!(
        log(&core).await[0].event,
        Some(SyncEvent::Merged {
            from_server: 0,
            from_device: 0,
            same: 3,
            ..
        })
    ));
}

#[tokio::test]
async fn qa_off_and_on_again_after_changes_on_both_sides_loses_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    core.set_rules_sync(SyncProvider::Gmail, false)
        .await
        .unwrap();
    let calls = gmail.count();

    // While off, the user adds a rule here and a filter in Gmail.
    let e = core
        .save_mail_rule(rule(
            "Events",
            vec![from("events.example")],
            vec![RuleAction::MarkRead],
        ))
        .await
        .unwrap();
    gmail.add(filter(
        "theirsF",
        json!({ "from": "friends.example" }),
        json!({ "removeLabelIds": ["UNREAD"] }),
    ));
    sync(&core).await;
    assert_eq!(gmail.count(), calls, "no call while off");

    core.set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(consent(&core, 1).await.state, ServerRulesState::Runs);
    // Each of them is on both sides once.
    assert_eq!(
        names(&core).await,
        [
            "A",
            "Bills",
            "Subject “Invoice”",
            "Events",
            "From friends.example"
        ],
    );
    assert!(link_of(&core, e.id).await.is_some());
    assert!(link_of(&core, a.id).await.is_some());
    assert_eq!(gmail.filters().len(), 6);
    assert!(copies(&gmail).is_empty(), "{:?}", gmail.filters());
}

/// A Gmail stand-in for several accounts, which keeps the filters of each
/// access token apart, and fails each request of a token in `failing`.
struct Gmails {
    origin: String,
    filters: Arc<Mutex<std::collections::HashMap<String, Vec<Value>>>>,
    failing: Arc<Mutex<Vec<String>>>,
}

impl Gmails {
    async fn start() -> Self {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let filters = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let failing = Arc::new(Mutex::new(Vec::<String>::new()));
        let (kept, fails) = (Arc::clone(&filters), Arc::clone(&failing));
        let made = Arc::new(AtomicUsize::new(0));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (kept, fails, made) =
                    (Arc::clone(&kept), Arc::clone(&fails), Arc::clone(&made));
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    let mut parts = line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let target = parts.next().unwrap_or_default().to_owned();
                    let (mut length, mut token) = (0, String::new());
                    loop {
                        let mut header = String::new();
                        stream.read_line(&mut header).await.unwrap();
                        if header.trim().is_empty() {
                            break;
                        }
                        if let Some((name, value)) = header.split_once(':') {
                            if name.eq_ignore_ascii_case("content-length") {
                                length = value.trim().parse().unwrap();
                            }
                            if name.eq_ignore_ascii_case("authorization") {
                                token = value.trim().trim_start_matches("Bearer ").to_owned();
                            }
                        }
                    }
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).await.unwrap();
                    let (status, answer) = if fails.lock().unwrap().contains(&token) {
                        (503, json!({ "error": { "message": "Backend Error" } }))
                    } else {
                        let mut all = kept.lock().unwrap();
                        let filters: &mut Vec<Value> = all.entry(token).or_default();
                        let path = "/gmail/v1/users/me/settings/filters";
                        match method.as_str() {
                            "GET" => (200, json!({ "filter": *filters })),
                            "POST" => {
                                let mut filter: Value = serde_json::from_slice(&body).unwrap();
                                filter["id"] =
                                    json!(format!("G{}", made.fetch_add(1, Ordering::SeqCst)));
                                filters.push(filter.clone());
                                (200, filter)
                            }
                            "DELETE" => {
                                let id = target.strip_prefix(&format!("{path}/")).unwrap();
                                filters.retain(|filter| filter["id"] != id);
                                (200, json!({}))
                            }
                            other => panic!("unexpected {other}"),
                        }
                    };
                    let answer = answer.to_string();
                    let response = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    stream
                        .get_mut()
                        .write_all(response.as_bytes())
                        .await
                        .unwrap();
                });
            }
        });
        Self {
            origin,
            filters,
            failing,
        }
    }

    /// The filters of the account with access token `token`.
    fn of(&self, token: &str) -> Vec<Value> {
        self.filters
            .lock()
            .unwrap()
            .get(token)
            .cloned()
            .unwrap_or_default()
    }

    fn add(&self, token: &str, filter: Value) {
        self.filters
            .lock()
            .unwrap()
            .entry(token.to_owned())
            .or_default()
            .push(filter);
    }
}

/// A core with Gmail accounts 1, ana@example.com, with access token
/// "access", and 2, team@example.com, with "access2". Both may change
/// their Gmail settings, and the sync with Gmail is off.
async fn two_accounts(directory: &tempfile::TempDir, gmails: &Gmails) -> Core {
    let stand_in = Gmail {
        origin: gmails.origin.clone(),
        filters: Arc::default(),
        requests: Arc::default(),
        mode: Arc::default(),
    };
    let core = core(directory, &stand_in, false).await;
    core.db
        .write(|conn| {
            conn.execute(
                "INSERT INTO accounts (id, email, provider, auth_kind, username,
                   incoming_host, incoming_port, smtp_host, smtp_port, created_at,
                   mail_protocol, settings_json)
                 VALUES (2, 'team@example.com', 'gmail', 'oauth2', 'team', 'h', 993, 'h',
                   587, 0, 'gmail',
                   '{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}')",
                [],
            )?;
            repo::server_rules::set_mirror(
                conn,
                2,
                &Mirror {
                    allowed: true,
                    ..Mirror::default()
                },
            )
        })
        .await
        .unwrap();
    core.sync_ctx()
        .tokens
        .store_initial(
            2,
            "access2".into(),
            Some(3600),
            Some("refresh".into()),
            "client".into(),
            None,
        )
        .await
        .unwrap();
    core
}

#[tokio::test]
async fn qa_two_gmail_accounts_sync_their_own_rules_and_one_failure_stops_not_the_other() {
    let directory = tempfile::tempdir().unwrap();
    let gmails = Gmails::start().await;
    let core = two_accounts(&directory, &gmails).await;
    let (a, _) = a_and_b();
    let a = put(&core, a).await;
    let team = put(
        &core,
        MailRule {
            account_id: Some(2),
            ..rule(
                "Team",
                vec![from("team.example")],
                vec![RuleAction::MarkRead],
            )
        },
    )
    .await;
    gmails.add("access2", c_filter());

    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked.len(), 2);
    assert!(
        checked
            .iter()
            .all(|checked| checked.state == ServerRulesState::Runs)
    );
    // Each account has its own rules on its own Gmail.
    let ana = gmails.of("access");
    assert_eq!(ana.len(), 1);
    assert_eq!(ana[0]["criteria"], json!({ "from": "news.example" }));
    let team_filters = gmails.of("access2");
    assert_eq!(team_filters.len(), 2, "{team_filters:?}");
    assert!(team_filters.contains(&c_filter()));
    let all = rules(&core).await;
    let invoice = all
        .iter()
        .find(|rule| rule.name == "Subject “Invoice”")
        .unwrap();
    assert_eq!(invoice.account_id, Some(2));
    assert_eq!(all.len(), 3);

    // Gmail fails for ana@example.com. The rules of team@example.com still
    // sync, and nothing of ana's is lost.
    gmails.failing.lock().unwrap().push("access".into());
    put(
        &core,
        MailRule {
            name: "A2".into(),
            conditions: vec![from("weekly.example")],
            ..a.clone()
        },
    )
    .await;
    put(
        &core,
        MailRule {
            conditions: vec![from("crew.example")],
            ..team.clone()
        },
    )
    .await;
    core.refresh_synced_rules(None).await.unwrap();
    let team_filters = gmails.of("access2");
    assert!(
        team_filters
            .iter()
            .any(|filter| filter["criteria"] == json!({ "from": "crew.example" })),
        "{team_filters:?}"
    );
    assert!(
        !team_filters
            .iter()
            .any(|filter| filter["criteria"] == json!({ "from": "team.example" }))
    );
    assert_eq!(gmails.of("access"), ana, "the failed Gmail kept its filter");
    assert_eq!(rules(&core).await.len(), 3);

    // Gmail works again, and the edit of A goes there.
    gmails.failing.lock().unwrap().clear();
    core.refresh_synced_rules(None).await.unwrap();
    let ana = gmails.of("access");
    assert_eq!(ana.len(), 1);
    assert_eq!(ana[0]["criteria"], json!({ "from": "weekly.example" }));
    assert_eq!(gmails.of("access2").len(), 2);
}

/// Starts the core again on the data of `directory`, as after a restart of
/// the app. The access token stays only in memory, so the core gets a new
/// one, as from Google's token server, which has no stand-in here.
async fn restarted(directory: &tempfile::TempDir, core: Core) -> Core {
    drop(core);
    let core = Core::start_mail_ui_with_credentials(
        Paths::for_tests(directory.path()),
        Arc::new(DevelopmentFileCredentialStore::new(
            directory.path().join("credentials.json"),
        )),
    )
    .await
    .unwrap();
    core.sync_ctx()
        .tokens
        .store_initial(
            1,
            "access".into(),
            Some(3600),
            Some("refresh".into()),
            "client".into(),
            None,
        )
        .await
        .unwrap();
    core
}

#[tokio::test]
async fn qa_a_restart_keeps_the_switches_and_the_links() {
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, b) = merged(&directory, &gmail).await;
    // On through the switch, as Settings does.
    core.set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    let (links, filters, before) = (
        state(&core).await.unwrap(),
        gmail.filters(),
        rules(&core).await,
    );

    let core = restarted(&directory, core).await;
    assert!(core.rules_sync_switches().await.unwrap().gmail);
    assert_eq!(state(&core).await.unwrap(), links);
    let calls = gmail.count();
    assert_eq!(sync(&core).await.state, ServerRulesState::Runs);
    assert!(
        gmail
            .requests_since(calls)
            .iter()
            .all(|(method, _)| method == "GET"),
        "the links still pair the rules and the filters"
    );
    assert_eq!(rules(&core).await, before);
    assert_eq!(gmail.filters(), filters);
    assert_eq!(link_of(&core, a.id).await.unwrap().server_id, "F0");
    assert_eq!(link_of(&core, b.id).await.unwrap().server_id, "theirsB");

    // Off, and a restart: still off, and still no call.
    core.set_rules_sync(SyncProvider::Gmail, false)
        .await
        .unwrap();
    let core = restarted(&directory, core).await;
    let switches = core.rules_sync_switches().await.unwrap();
    assert!(!switches.gmail);
    assert_eq!(switches.gmail_accounts, ["ana@example.com"]);
    let calls = gmail.count();
    assert_eq!(sync(&core).await.state, ServerRulesState::Runs);
    assert_eq!(gmail.count(), calls);
    assert_eq!(rules(&core).await, before);
    // On again after the restart: it asks for the permission again.
    let checked = core
        .set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(checked[0].state, ServerRulesState::Allow);
    assert_eq!(gmail.count(), calls);
}

#[tokio::test]
async fn qa_an_edit_here_while_off_comes_back_with_its_old_version() {
    // The user edits A while the sync is off, and turns it on again. Its
    // old filter is still on Gmail. The switch-off forgot the links, so the
    // first merge keeps both versions, and the user deletes the one that
    // they do not want (issue Q1 of QA 146 round 1).
    let directory = tempfile::tempdir().unwrap();
    let gmail = Gmail::start().await;
    let (core, a, _) = merged(&directory, &gmail).await;
    let before = gmail.ids();
    core.set_rules_sync(SyncProvider::Gmail, false)
        .await
        .unwrap();
    core.save_mail_rule(MailRule {
        conditions: vec![from("updates.example")],
        ..a.clone()
    })
    .await
    .unwrap();
    core.set_rules_sync(SyncProvider::Gmail, true)
        .await
        .unwrap();
    assert_eq!(consent(&core, 1).await.state, ServerRulesState::Runs);

    // The edited rule and its old version are both here.
    let after = rules(&core).await;
    let filters = gmail.filters();
    assert_eq!(
        after.len(),
        4,
        "rules {after:#?}, filters {filters:#?}, log {:#?}",
        log(&core).await
    );
    let edited = get(&core, a.id).await.unwrap();
    assert_eq!(edited.conditions, vec![from("updates.example")]);
    let old = after
        .iter()
        .find(|rule| rule.id != a.id && rule.conditions == vec![from("news.example")])
        .expect("the old version of A came back");
    assert_eq!(old.actions, vec![RuleAction::Archive]);
    // Gmail has one filter for each, and no filter of the user is gone.
    let archive = json!({ "removeLabelIds": ["INBOX"] });
    for (rule, domain) in [(a.id, "updates.example"), (old.id, "news.example")] {
        let item = filter("", json!({ "from": domain }), archive.clone());
        let form = gmail::canonical(&item);
        let like = filters
            .iter()
            .filter(|filter| gmail::canonical(filter) == form)
            .collect::<Vec<_>>();
        assert_eq!(like.len(), 1, "{domain}: {filters:#?}");
        assert_eq!(
            link_of(&core, rule).await.unwrap().server_id,
            like[0]["id"].as_str().unwrap()
        );
    }
    assert_eq!(filters.len(), 5, "{filters:#?}");
    for id in &before {
        assert!(gmail.ids().contains(id), "{id} is gone: {filters:#?}");
    }
    assert!(copies(&gmail).is_empty());

    // One more pass makes no further copy.
    assert_eq!(sync(&core).await.state, ServerRulesState::Runs);
    assert_eq!(rules(&core).await, after);
    assert_eq!(gmail.filters(), filters);
}
