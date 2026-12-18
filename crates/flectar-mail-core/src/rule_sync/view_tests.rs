//! What Settings → Rules shows of the sync: where the rules are, and the
//! server items that rules can't express.

use super::*;
use crate::db::testutil;
use crate::models::{RuleAction, RuleCondition, RuleField, RuleHere, RuleOp, ServerRulesState};
use serde_json::json;
use state::{Link, Local, Origin};

/// Gmail account 1, ana@example.com, with label Bills (Label_1), and
/// Outlook account 2, sam@example.com.
fn conn() -> Connection {
    let conn = testutil::conn();
    testutil::seed_account(&conn);
    conn.execute_batch(
        "UPDATE accounts SET provider = 'gmail', mail_protocol = 'gmail',
                             auth_kind = 'oauth2', email = 'ana@example.com'
         WHERE id = 1;
         INSERT INTO accounts (id, email, provider, auth_kind, username, incoming_host,
                               incoming_port, smtp_host, smtp_port, created_at,
                               mail_protocol, settings_json)
           VALUES (2, 'sam@example.com', 'microsoft', 'oauth2', 'sam', 'h', 993, 'h', 587,
                   0, 'imap',
                   '{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}');
         INSERT INTO folders (id, account_id, path, role) VALUES (5, 1, 'Bills', NULL);
         INSERT INTO labels (id, name, color, keyword, position, scope, owner_account_id,
                             origin)
           VALUES (6, 'Bills', '#6b7280', 'Bills', 0, 'account', 1, 'provider');
         INSERT INTO gmail_labels (account_id, provider_id, name, kind, folder_id,
                                   local_label_id)
           VALUES (1, 'Label_1', 'Bills', 'user', 5, 6);",
    )
    .unwrap();
    conn
}

fn switch(conn: &Connection, gmail: bool, outlook: bool) {
    let mut settings = repo::settings::get(conn).unwrap();
    settings.rules_sync_gmail = gmail;
    settings.rules_sync_outlook = outlook;
    repo::settings::set(conn, &settings).unwrap();
}

fn rule(account_id: Option<i64>, name: &str, op: RuleOp, value: &str) -> MailRule {
    MailRule {
        id: 0,
        account_id,
        name: name.into(),
        enabled: true,
        match_all: true,
        conditions: vec![RuleCondition {
            field: RuleField::From,
            header: String::new(),
            op,
            value: value.into(),
            negate: false,
        }],
        actions: vec![RuleAction::MarkRead],
        stop: false,
    }
}

fn save(conn: &Connection, rule: MailRule) -> MailRule {
    repo::rules::save(conn, &rule, 1).unwrap()
}

fn link(rule_id: i64, digest: String) -> Link {
    Link {
        rule_id,
        server_id: format!("F{rule_id}"),
        server: json!({}),
        rule: digest,
        local: Local::default(),
        origin: Origin::App,
        synced_at: 1,
        sequence: None,
        moving: None,
    }
}

#[test]
fn rows_tell_what_syncs_what_waits_and_what_stays_here() {
    let conn = conn();
    let synced = save(
        &conn,
        rule(Some(1), "News", RuleOp::Contains, "news.example"),
    );
    let edited = save(
        &conn,
        rule(Some(1), "Shop", RuleOp::Contains, "shop.example"),
    );
    let new = save(
        &conn,
        rule(Some(1), "Club", RuleOp::Contains, "club.example"),
    );
    let refused = save(
        &conn,
        rule(Some(1), "Boss", RuleOp::Contains, "boss.example"),
    );
    let pattern = save(&conn, rule(Some(1), "Codes", RuleOp::Matches, "^[0-9]+$"));
    let twin = save(
        &conn,
        rule(Some(1), "News again", RuleOp::Contains, "news.example"),
    );
    let every = save(
        &conn,
        rule(None, "Everyone", RuleOp::Contains, "all.example"),
    );
    let other = save(
        &conn,
        rule(Some(2), "Boss", RuleOp::Is, "boss@work.example"),
    );
    let mut state = State::new(SyncProvider::Gmail, "ana@example.com");
    state.links = vec![
        link(synced.id, gmail::digest(&synced)),
        link(edited.id, "an older version".into()),
        link(refused.id, "an older version".into()),
    ];
    state.read_only.push(ReadOnly {
        server_id: "F9".into(),
        item: json!({
            "id": "F9",
            "criteria": { "from": "sam@example.org", "query": "older_than:2d" },
            "action": { "forward": "me@example.org", "addLabelIds": ["Label_1", "STARRED"],
                        "removeLabelIds": ["INBOX"] },
        }),
        why: ReadOnlyWhy::Forward,
        place: 4,
    });
    state::write(&conn, 1, &state).unwrap();
    // The last pass found that Gmail has the twin's filter for News, and
    // that Gmail refuses the new filter for Boss.
    repo::server_rules::store(
        &conn,
        &ServerRules {
            account_id: 1,
            state: ServerRulesState::Runs,
            on_server: vec![synced.id],
            here: vec![
                RuleHere {
                    rule_id: twin.id,
                    why: RuleHereWhy::Twin,
                },
                RuleHere {
                    rule_id: refused.id,
                    why: RuleHereWhy::Unsupported,
                },
            ],
            checked_at: 1,
        },
        None,
    )
    .unwrap();

    // Off, nothing syncs.
    switch(&conn, false, false);
    assert!(views(&conn).unwrap().is_empty());

    switch(&conn, true, false);
    let views = views(&conn).unwrap();
    assert_eq!(views.len(), 1, "only the Gmail account syncs");
    let view = &views[0];
    assert_eq!((view.account_id, view.provider), (1, SyncProvider::Gmail));
    let place_of = |id| {
        view.rules
            .iter()
            .find(|rule| rule.rule_id == id)
            .map(|rule| rule.place)
    };
    assert_eq!(place_of(synced.id), Some(SyncPlace::Synced));
    assert_eq!(place_of(edited.id), Some(SyncPlace::Changed));
    // Gmail still runs the filter from before the edit that it refused.
    assert_eq!(place_of(refused.id), Some(SyncPlace::Changed));
    assert_eq!(place_of(new.id), Some(SyncPlace::New));
    assert_eq!(
        place_of(pattern.id),
        Some(SyncPlace::Here(RuleHereWhy::Pattern))
    );
    assert_eq!(place_of(twin.id), Some(SyncPlace::Here(RuleHereWhy::Twin)));
    // Rules of all accounts and of other accounts are not the account's.
    assert_eq!(place_of(every.id), None);
    assert_eq!(place_of(other.id), None);

    // The forward reads in plain parts, with the label's name.
    let item = &view.read_only[0];
    assert_eq!(
        (
            item.server_id.as_str(),
            item.name.as_str(),
            item.why,
            item.rules_before
        ),
        ("F9", "", ReadOnlyWhy::Forward, None)
    );
    let parts = item
        .lines
        .iter()
        .map(|line| (line.part, line.value.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        parts,
        [
            (ItemPart::From, "sam@example.org"),
            (ItemPart::Search, "older_than:2d"),
            (ItemPart::Label, "Bills"),
            (ItemPart::Star, ""),
            (ItemPart::SkipInbox, ""),
            (ItemPart::Forward, "me@example.org"),
        ]
    );
}

#[test]
fn a_state_of_another_address_shows_nothing_synced() {
    let conn = conn();
    let rule = save(
        &conn,
        rule(Some(1), "News", RuleOp::Contains, "news.example"),
    );
    let mut state = State::new(SyncProvider::Gmail, "someone@example.com");
    state.links = vec![link(rule.id, gmail::digest(&rule))];
    state::write(&conn, 1, &state).unwrap();
    switch(&conn, true, true);
    let views = views(&conn).unwrap();
    assert_eq!(views.len(), 2, "both accounts sync");
    assert_eq!(views[0].rules[0].place, SyncPlace::New);
    assert!(views[0].read_only.is_empty());
    assert_eq!(views[1].provider, SyncProvider::Outlook);
    // A work account, until its sign-in tells a personal one.
    assert!(!views[1].personal_microsoft);
    conn.execute(
        "UPDATE accounts SET settings_json =
           json_set(settings_json, '$.microsoftTenant', ?1) WHERE id = 2",
        params![crate::models::PERSONAL_MICROSOFT_TENANT],
    )
    .unwrap();
    assert!(super::views(&conn).unwrap()[1].personal_microsoft);
}

#[test]
fn outlook_rules_read_in_plain_parts() {
    let conn = conn();
    let rule = save(
        &conn,
        rule(Some(2), "Boss", RuleOp::Is, "boss@work.example"),
    );
    let mut state = State::new(SyncProvider::Outlook, "sam@example.com");
    state.links = vec![link(rule.id, outlook::digest(&rule))];
    state.read_only = vec![ReadOnly {
        server_id: "R1".into(),
        item: json!({
            "id": "R1",
            "displayName": " Forward to Kim ",
            "isEnabled": false,
            "conditions": {
                "importance": "high",
                "senderContains": ["shop.example", "store.example"],
                "withinSizeRange": { "minimumSize": 101, "maximumSize": 2_147_483_647 },
            },
            "exceptions": {
                "subjectContains": ["Receipt"],
                "withinSizeRange": { "minimumSize": 101, "maximumSize": 499 },
            },
            "actions": {
                "stopProcessingRules": true,
                "forwardTo": [{ "emailAddress": { "address": "kim@example.org" } }],
                "markAsRead": true,
                "assignCategories": ["Orange"],
            },
        }),
        why: ReadOnlyWhy::Forward,
        place: 0,
    }];
    state::write(&conn, 2, &state).unwrap();
    switch(&conn, false, true);
    let views = views(&conn).unwrap();
    let view = &views[0];
    assert_eq!(view.provider, SyncProvider::Outlook);
    assert_eq!(view.rules[0].place, SyncPlace::Synced);
    let item = &view.read_only[0];
    assert_eq!(item.name, "Forward to Kim");
    let parts = item
        .lines
        .iter()
        .map(|line| (line.part.as_str(), line.value.as_str(), line.except))
        .collect::<Vec<_>>();
    assert_eq!(
        parts,
        [
            ("from", "shop.example, store.example", false),
            ("larger", "100", false),
            ("condition", "importance", false),
            ("subject", "Receipt", true),
            ("larger", "100", true),
            ("smaller", "500", true),
            ("categories", "Orange", false),
            ("forward", "kim@example.org", false),
            ("mark-read", "", false),
            ("stop", "", false),
            ("off", "", false),
        ]
    );
}

#[test]
fn gmail_sizes_read_as_the_filter_has_them() {
    let size = |criteria: serde_json::Value| {
        gmail_lines(&json!({ "criteria": criteria }), &[])
            .into_iter()
            .map(|line| (line.part.as_str(), line.value))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        size(json!({ "size": 2048, "sizeComparison": "larger" })),
        [("larger", "2".to_owned())]
    );
    assert_eq!(
        size(json!({ "size": 1500, "sizeComparison": "smaller" })),
        [("smaller", "1.46".to_owned())]
    );
    assert_eq!(
        size(json!({ "size": 1024, "sizeComparison": "unspecified" })),
        [("condition", "size unspecified 1024".to_owned())]
    );
    assert_eq!(
        size(json!({ "size": 1024 })),
        [("condition", "size 1024".to_owned())]
    );
}
