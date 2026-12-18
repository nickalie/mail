use super::*;
use crate::db::{repo, testutil};
use serde_json::json;

fn state() -> State {
    State {
        last_ok_at: 1_797_487_015_000,
        links: vec![Link {
            rule_id: 12,
            server_id: "ANe1Bmj".into(),
            server: json!({
                "criteria": { "from": "billing@shop.example" },
                "action": { "addLabelIds": ["Label_7"] },
            }),
            rule: "9f2c41aa07d3e1b2".into(),
            local: Local {
                name: Some("Receipts".into()),
                tabs: vec!["important".into()],
                stop: Some(false),
                enabled: Some(true),
            },
            origin: Origin::Server,
            synced_at: 1_797_487_015_000,
            sequence: None,
            moving: None,
        }],
        read_only: vec![ReadOnly {
            server_id: "ANe1Bxx".into(),
            item: json!({ "id": "ANe1Bxx", "action": { "forward": "sam@example.org" } }),
            why: ReadOnlyWhy::Forward,
            place: 3,
        }],
        pending: Some(json!({ "criteria": { "subject": "Invoice" } })),
        ..State::new(SyncProvider::Gmail, "ana@example.com")
    }
}

#[test]
fn the_state_survives_a_write_and_a_read() {
    let conn = testutil::conn();
    testutil::seed_account(&conn);
    assert_eq!(
        read(&conn, 1, SyncProvider::Gmail, "ana@example.com").unwrap(),
        None
    );
    write(&conn, 1, &state()).unwrap();
    assert_eq!(
        read(&conn, 1, SyncProvider::Gmail, "ana@example.com").unwrap(),
        Some(state())
    );
    // The address is compared without regard to case.
    assert_eq!(
        read(&conn, 1, SyncProvider::Gmail, " Ana@Example.com").unwrap(),
        Some(state())
    );
}

#[test]
fn the_state_is_kept_as_the_design_names_it() {
    let conn = testutil::conn();
    write(&conn, 7, &state()).unwrap();
    let json: String = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = 'rules-sync:7'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["v"], 1);
    assert_eq!(value["provider"], "gmail");
    assert_eq!(value["email"], "ana@example.com");
    assert_eq!(value["lastOkAt"], 1_797_487_015_000_i64);
    assert_eq!(value["links"][0]["ruleId"], 12);
    assert_eq!(value["links"][0]["serverId"], "ANe1Bmj");
    assert_eq!(value["links"][0]["origin"], "server");
    assert_eq!(value["links"][0]["local"]["tabs"][0], "important");
    assert_eq!(value["readOnly"][0]["why"], "forward");
    assert_eq!(value["readOnly"][0]["place"], 3);
}

#[test]
fn a_state_for_another_address_is_ignored() {
    let conn = testutil::conn();
    write(&conn, 1, &state()).unwrap();
    assert_eq!(
        read(&conn, 1, SyncProvider::Gmail, "new@example.com").unwrap(),
        None
    );
}

#[test]
fn a_state_for_another_provider_or_form_is_ignored() {
    let conn = testutil::conn();
    write(&conn, 1, &state()).unwrap();
    assert_eq!(
        read(&conn, 1, SyncProvider::Outlook, "ana@example.com").unwrap(),
        None
    );
    let newer = State {
        v: VERSION + 1,
        ..state()
    };
    write(&conn, 1, &newer).unwrap();
    assert_eq!(
        read(&conn, 1, SyncProvider::Gmail, "ana@example.com").unwrap(),
        None
    );
    conn.execute(
        "UPDATE app_settings SET value = '{not json' WHERE key = 'rules-sync:1'",
        [],
    )
    .unwrap();
    assert_eq!(
        read(&conn, 1, SyncProvider::Gmail, "ana@example.com").unwrap(),
        None
    );
}

#[test]
fn a_saved_state_without_optional_fields_reads() {
    let conn = testutil::conn();
    conn.execute(
        "INSERT INTO app_settings (key, value)
         VALUES ('rules-sync:1', '{\"v\":1,\"provider\":\"outlook\",\"email\":\"sam@example.com\"}')",
        [],
    )
    .unwrap();
    assert_eq!(
        read(&conn, 1, SyncProvider::Outlook, "sam@example.com").unwrap(),
        Some(State::new(SyncProvider::Outlook, "sam@example.com"))
    );
}

#[test]
fn delete_forgets_only_that_account() {
    let conn = testutil::conn();
    write(&conn, 1, &state()).unwrap();
    write(&conn, 2, &state()).unwrap();
    delete(&conn, 1).unwrap();
    assert_eq!(
        read(&conn, 1, SyncProvider::Gmail, "ana@example.com").unwrap(),
        None
    );
    assert!(
        read(&conn, 2, SyncProvider::Gmail, "ana@example.com")
            .unwrap()
            .is_some()
    );
}

#[test]
fn removing_the_account_deletes_its_state() {
    let conn = testutil::conn();
    testutil::seed_account(&conn);
    write(&conn, 1, &state()).unwrap();
    repo::accounts::delete(&conn, 1).unwrap();
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM app_settings WHERE key = 'rules-sync:1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn the_off_mark_stays_until_the_sync_is_on_or_the_account_goes() {
    let conn = testutil::conn();
    testutil::seed_account(&conn);
    assert!(!is_off(&conn, 1).unwrap());
    set_off(&conn, 1, true).unwrap();
    set_off(&conn, 1, true).unwrap();
    assert!(is_off(&conn, 1).unwrap());
    assert!(!is_off(&conn, 2).unwrap());
    set_off(&conn, 1, false).unwrap();
    assert!(!is_off(&conn, 1).unwrap());
    set_off(&conn, 1, true).unwrap();
    repo::accounts::delete(&conn, 1).unwrap();
    assert!(!is_off(&conn, 1).unwrap());
}
