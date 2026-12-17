use super::*;
use crate::db::repo::agent_activity::{self, NewAgentActivity};
use crate::db::testutil;
use crate::models::{AgentOutcome, RuleCondition, RuleField, RuleOp};
use rusqlite::OptionalExtension;

fn rule(name: &str, account_id: Option<i64>, actions: Vec<RuleAction>) -> MailRule {
    MailRule {
        id: 0,
        account_id,
        name: name.into(),
        enabled: true,
        match_all: true,
        conditions: vec![RuleCondition {
            field: RuleField::From,
            header: String::new(),
            op: RuleOp::Contains,
            value: "supplier.example".into(),
            negate: false,
        }],
        actions,
        stop: false,
    }
}

/// A core with account 1, its Inbox (1), Archive (2) and Receipts (3), and
/// the label Later (7). Its server runs no rules, so nothing asks it.
async fn start(folder: &std::path::Path) -> Core {
    let core = Core::start_mail_ui(crate::config::Paths::for_tests(folder))
        .await
        .unwrap();
    core.db
        .write(|conn| {
            testutil::seed_account(conn);
            conn.execute_batch(
                "INSERT INTO folders (id, account_id, path, role) VALUES
                    (2, 1, 'Archive', 'archive'), (3, 1, 'Receipts', NULL);
                 INSERT INTO labels (id, name, keyword) VALUES (7, 'Later', 'later');
                 INSERT INTO server_rules
                    (account_id, state_json, on_server_json, here_json, checked_at)
                 VALUES (1, '{\"kind\":\"unavailable\"}', '[]', '[]', 0);",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    core
}

async fn saved(core: &Core, name: &str) -> MailRule {
    core.save_mail_rule(rule(name, Some(1), vec![RuleAction::MarkRead]))
        .await
        .unwrap()
}

/// Logs `change` as an agent's, and gives the entry's id.
async fn log(core: &Core, change: RuleChange) -> i64 {
    log_at(core, change, now_ms()).await
}

async fn log_at(core: &Core, change: RuleChange, occurred_at: i64) -> i64 {
    core.record_agent_activity(NewAgentActivity {
        occurred_at,
        agent: "Test agent".into(),
        tool: "update_rule".into(),
        account_id: Some(1),
        folder_id: None,
        items: 1,
        outcome: AgentOutcome::Done,
        action_ids: Vec::new(),
        label_changes: Vec::new(),
        rule_change: Some(change),
    })
    .await
    .unwrap();
    core.agent_activity(1).await.unwrap()[0].id
}

async fn names(core: &Core) -> Vec<String> {
    core.mail_rules()
        .await
        .unwrap()
        .into_iter()
        .map(|rule| rule.name)
        .collect()
}

/// The undo data that is stored now.
async fn kept(core: &Core) -> Vec<String> {
    core.db
        .read(|conn| {
            let mut stmt =
                conn.prepare("SELECT key FROM app_settings WHERE key GLOB 'agent-*' ORDER BY key")?;
            let keys = stmt
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(keys)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn undo_deletes_a_rule_an_agent_made_unless_the_user_changed_it() {
    let temp = tempfile::tempdir().unwrap();
    let core = start(temp.path()).await;
    saved(&core, "Mine").await;
    let make = || rule("Agent's", None, vec![RuleAction::Star]);
    let (_, change) = core.save_agent_rule(make(), None).await.unwrap().unwrap();
    let entry = log(&core, change).await;
    assert_eq!(names(&core).await, ["Mine", "Agent's"]);
    assert!(core.agent_activity(1).await.unwrap()[0].undoable);
    assert!(core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(names(&core).await, ["Mine"]);
    let undone = core.agent_activity(1).await.unwrap().remove(0);
    assert!(undone.undone && !undone.undoable);
    assert!(!core.undo_agent_activity(entry).await.unwrap(), "once");

    let (made, change) = core.save_agent_rule(make(), None).await.unwrap().unwrap();
    let entry = log(&core, change).await;
    core.set_mail_rule_enabled(made.id, false).await.unwrap();
    assert!(!core.agent_activity(1).await.unwrap()[0].undoable);
    assert!(!core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(names(&core).await, ["Mine", "Agent's"]);
    // The refusal leaves the entry as it was: the user can turn the rule on
    // again, and then undo it.
    assert!(!core.agent_activity(1).await.unwrap()[0].undone);
    core.set_mail_rule_enabled(made.id, true).await.unwrap();
    assert!(core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(names(&core).await, ["Mine"]);
}

#[tokio::test]
async fn undo_puts_a_changed_rule_back_unless_the_user_changed_it_since() {
    let temp = tempfile::tempdir().unwrap();
    let core = start(temp.path()).await;
    let first = saved(&core, "First").await;
    saved(&core, "Second").await;
    let changed = MailRule {
        name: "Renamed".into(),
        stop: true,
        actions: vec![RuleAction::Move { folder: 3 }],
        ..first.clone()
    };
    let (after, change) = core
        .save_agent_rule(changed.clone(), Some(first.clone()))
        .await
        .unwrap()
        .unwrap();
    let entry = log(&core, change).await;
    assert_eq!(names(&core).await, ["Renamed", "Second"]);
    assert!(core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(core.mail_rules().await.unwrap()[0], first);

    let (_, change) = core
        .save_agent_rule(after, Some(first.clone()))
        .await
        .unwrap()
        .unwrap();
    let entry = log(&core, change).await;
    let edited = MailRule {
        name: "The user's words".into(),
        ..changed.clone()
    };
    core.save_mail_rule(edited.clone()).await.unwrap();
    assert!(!core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(core.mail_rules().await.unwrap()[0], edited);

    // An agent that saw the rule before the user's edit changes nothing.
    assert_eq!(
        core.save_agent_rule(first.clone(), Some(changed.clone()))
            .await
            .unwrap(),
        None
    );
    assert_eq!(core.delete_agent_rule(changed).await.unwrap(), None);
    assert_eq!(core.mail_rules().await.unwrap()[0], edited);
}

#[tokio::test]
async fn undo_puts_a_deleted_rule_back_in_its_place() {
    let temp = tempfile::tempdir().unwrap();
    let core = start(temp.path()).await;
    for name in ["One", "Two", "Three", "Four"] {
        saved(&core, name).await;
    }
    let rules = core.mail_rules().await.unwrap();
    let delete = async |index: usize| {
        let change = core
            .delete_agent_rule(rules[index].clone())
            .await
            .unwrap()
            .unwrap();
        log(&core, change).await
    };
    let two = delete(1).await;
    assert_eq!(names(&core).await, ["One", "Three", "Four"]);
    assert!(core.undo_agent_activity(two).await.unwrap());
    assert_eq!(core.mail_rules().await.unwrap(), rules, "with its id");

    // The rule before it went too, and the user made one more: it goes after
    // the nearest rule that came before it.
    let three = delete(2).await;
    core.delete_mail_rule(rules[1].id).await.unwrap();
    saved(&core, "Five").await;
    assert!(core.undo_agent_activity(three).await.unwrap());
    assert_eq!(names(&core).await, ["One", "Three", "Four", "Five"]);

    // The first one has none before it.
    let one = delete(0).await;
    assert!(core.undo_agent_activity(one).await.unwrap());
    assert_eq!(names(&core).await, ["One", "Three", "Four", "Five"]);

    // The last one's id went to another rule.
    let last = core.mail_rules().await.unwrap()[3].clone();
    let change = core.delete_agent_rule(last.clone()).await.unwrap().unwrap();
    let entry = log(&core, change).await;
    assert_eq!(saved(&core, "Six").await.id, last.id);
    assert!(core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(names(&core).await, ["One", "Three", "Four", "Five", "Six"]);
}

#[tokio::test]
async fn undo_restores_the_order_unless_the_user_changed_it_since() {
    let temp = tempfile::tempdir().unwrap();
    let core = start(temp.path()).await;
    let mut ids = Vec::new();
    for name in ["One", "Two", "Three"] {
        ids.push(saved(&core, name).await.id);
    }
    let turned = vec![ids[2], ids[0], ids[1]];
    let reorder = async || {
        let before = core.mail_rules().await.unwrap();
        let change = core
            .reorder_agent_rules(before.iter().map(|rule| rule.id).collect(), turned.clone())
            .await
            .unwrap()
            .unwrap();
        log(&core, change).await
    };
    let entry = reorder().await;
    assert_eq!(names(&core).await, ["Three", "One", "Two"]);
    // A rule made since keeps its place.
    let four = saved(&core, "Four").await;
    assert!(core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(names(&core).await, ["One", "Two", "Three", "Four"]);
    core.delete_mail_rule(four.id).await.unwrap();

    let entry = reorder().await;
    core.reorder_mail_rules(vec![ids[1], ids[2], ids[0]])
        .await
        .unwrap();
    assert!(!core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(names(&core).await, ["Two", "Three", "One"]);
    // An order the agent saw before the user's is refused too.
    assert_eq!(
        core.reorder_agent_rules(turned.clone(), ids.clone())
            .await
            .unwrap(),
        None
    );
    assert_eq!(names(&core).await, ["Two", "Three", "One"]);
}

#[tokio::test]
async fn a_rule_stays_gone_with_its_account() {
    let temp = tempfile::tempdir().unwrap();
    let core = start(temp.path()).await;
    let mine = saved(&core, "Mine").await;
    let change = core.delete_agent_rule(mine).await.unwrap().unwrap();
    let entry = log(&core, change).await;
    core.db
        .write(|conn| {
            conn.execute("DELETE FROM accounts WHERE id = 1", [])?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(!core.undo_agent_activity(entry).await.unwrap());
    assert!(names(&core).await.is_empty());
}

#[tokio::test]
async fn undo_data_goes_with_its_entry_and_after_a_week() {
    let temp = tempfile::tempdir().unwrap();
    let core = start(temp.path()).await;
    let first = saved(&core, "First").await;
    let switched = MailRule {
        enabled: false,
        ..first.clone()
    };
    let change = RuleChange::Changed {
        before: first,
        after: switched,
    };
    let week_ago = now_ms() - agent_activity::UNDO_FOR_MS;
    let entry = log_at(&core, change.clone(), week_ago - 1).await;
    assert!(!core.agent_activity(1).await.unwrap()[0].undoable);
    assert!(!core.undo_agent_activity(entry).await.unwrap());
    core.forget_old_rule_changes().await.unwrap();
    assert!(kept(&core).await.is_empty());

    let entry = log(&core, change.clone()).await;
    assert_eq!(kept(&core).await, [format!("agent-undo:{entry}")]);
    core.clear_agent_activity().await.unwrap();
    assert!(kept(&core).await.is_empty());

    // The oldest entries go as new ones come, with what they keep.
    log(&core, change.clone()).await;
    core.db
        .write(|conn| {
            for _ in 0..agent_activity::KEPT {
                agent_activity::record(
                    conn,
                    &NewAgentActivity {
                        occurred_at: now_ms() + 1,
                        agent: "Test agent".into(),
                        tool: "list_rules".into(),
                        account_id: None,
                        folder_id: None,
                        items: 1,
                        outcome: AgentOutcome::Done,
                        action_ids: Vec::new(),
                        label_changes: Vec::new(),
                        rule_change: None,
                    },
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    assert!(kept(&core).await.is_empty());

    // Undone, it has nothing more to keep.
    let (_, change) = core
        .save_agent_rule(rule("New", None, vec![RuleAction::Star]), None)
        .await
        .unwrap()
        .unwrap();
    let entry = log_at(&core, change, now_ms() + 10).await;
    assert!(core.undo_agent_activity(entry).await.unwrap());
    core.forget_old_rule_changes().await.unwrap();
    assert!(kept(&core).await.is_empty());
}

#[tokio::test]
async fn a_run_counts_only_mail_agents_may_read_and_is_undone_with_its_labels() {
    let temp = tempfile::tempdir().unwrap();
    let core = start(temp.path()).await;
    let ids = core
        .db
        .write(|conn| {
            let mut ids = Vec::new();
            for (index, from) in [
                "a@supplier.example",
                "b@supplier.example",
                "c@supplier.example",
                "d@friend.example",
            ]
            .into_iter()
            .enumerate()
            {
                let (_, id) = testutil::seed_message(conn, from, "Invoice", false);
                conn.execute(
                    "UPDATE messages SET date = ?2 WHERE id = ?1",
                    [id, 1000 + index as i64],
                )?;
                ids.push(id);
            }
            // The first has the label already. The second is in a folder
            // agents cannot read too.
            conn.execute(
                "INSERT INTO message_labels (message_id, label_id) VALUES (?1, 7)",
                [ids[0]],
            )?;
            conn.execute(
                "INSERT INTO message_folders (message_id, folder_id) VALUES (?1, 3)",
                [ids[1]],
            )?;
            Ok(ids)
        })
        .await
        .unwrap();
    let file = rule(
        "Invoices",
        Some(1),
        vec![
            RuleAction::Archive,
            RuleAction::Label { label: 7 },
            RuleAction::MarkRead,
        ],
    );
    let matched = async |cursor| {
        core.agent_rule_matches(file.clone(), vec![1, 2], cursor)
            .await
            .unwrap()
            .messages
    };
    let found = matched(None).await;
    assert_eq!(
        found.iter().map(|at| at.message_id).collect::<Vec<_>>(),
        [ids[2], ids[0]]
    );
    assert_eq!(matched(Some(found[0])).await, [found[1]]);
    assert!(matched(Some(found[1])).await.is_empty());

    let run = core
        .run_agent_rule(file.clone(), vec![ids[2], ids[0]])
        .await
        .unwrap();
    assert_eq!(
        run.label_changes,
        [LabelChange {
            message_id: ids[2],
            label_id: 7,
            added: true
        }]
    );
    assert!(matched(None).await.is_empty(), "archived");
    core.record_agent_activity(NewAgentActivity {
        occurred_at: now_ms(),
        agent: "Test agent".into(),
        tool: "run_rule".into(),
        account_id: Some(1),
        folder_id: None,
        items: 2,
        outcome: AgentOutcome::Done,
        action_ids: run.action_ids,
        label_changes: run.label_changes,
        rule_change: None,
    })
    .await
    .unwrap();
    let entry = core.agent_activity(1).await.unwrap()[0].id;
    assert!(core.undo_agent_activity(entry).await.unwrap());
    assert_eq!(matched(None).await, found, "back in the Inbox");
    assert_eq!(
        core.messages_with_label(ids.clone(), 7).await.unwrap(),
        [ids[0]],
        "the label it had stays"
    );
    let unread: i64 = core
        .db
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM messages WHERE is_read = 0",
                [],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(unread, 4);
}

#[tokio::test]
async fn undo_of_a_run_takes_a_copy_back_here_and_on_the_server() {
    // A copy that a move of the same run follows, and a copy alone, after
    // which the user put the mail in Trash (4), or moved it from the Inbox
    // into the copy while it is in a second folder too. Each time the server
    // has the changes, and a sync made the copy the main folder.
    let cases = [
        (
            vec![
                RuleAction::Copy { folder: 3 },
                RuleAction::Move { folder: 2 },
            ],
            vec![2, 3],
            "",
            vec![1],
        ),
        (
            vec![RuleAction::Copy { folder: 3 }],
            vec![1, 3],
            "DELETE FROM message_folders WHERE message_id = ?1 AND folder_id = 1;
             INSERT INTO message_folders (message_id, folder_id) VALUES (?1, 4);",
            vec![4],
        ),
        (
            vec![RuleAction::Copy { folder: 3 }],
            vec![1, 3],
            "DELETE FROM message_folders WHERE message_id = ?1 AND folder_id = 1;
             INSERT INTO message_folders (message_id, folder_id) VALUES (?1, 2);
             INSERT INTO pending_actions (account_id, kind, message_id, payload, state, created_at)
             VALUES (1, 'move', ?1, '{\"srcFolderId\":1,\"targetFolderId\":3}', 'done', 0);",
            vec![2, 3],
        ),
    ];
    for (actions, ran, moved, back) in cases {
        let temp = tempfile::tempdir().unwrap();
        let core = start(temp.path()).await;
        let message_id = core
            .db
            .write(|conn| {
                conn.execute_batch(
                    "UPDATE accounts SET mail_protocol = 'jmap' WHERE id = 1;
                 INSERT INTO folders (id, account_id, path, role) VALUES (4, 1, 'Trash', 'trash');
                 UPDATE folders SET jmap_id = 'mailbox-' || id WHERE account_id = 1;",
                )?;
                let (_, id) = testutil::seed_message(conn, "a@supplier.example", "Invoice", false);
                conn.execute(
                    "INSERT INTO message_folders (message_id, folder_id) VALUES (?1, 1)",
                    [id],
                )?;
                Ok(id)
            })
            .await
            .unwrap();
        let mailboxes = async || {
            core.db
                .read(move |conn| {
                    let mut stmt = conn.prepare(
                        "SELECT folder_id FROM message_folders WHERE message_id = ?1
                     ORDER BY folder_id",
                    )?;
                    let ids = stmt
                        .query_map([message_id], |row| row.get::<_, i64>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(ids)
                })
                .await
                .unwrap()
        };
        let file = rule("Receipts", Some(1), actions);

        let run = core.run_agent_rule(file, vec![message_id]).await.unwrap();
        assert_eq!(mailboxes().await, ran);
        let ids = run.action_ids.clone();
        core.db
            .write(move |conn| {
                for id in ids {
                    repo::actions::set_state(conn, id, "done", None)?;
                }
                for change in moved.split(';').filter(|sql| !sql.trim().is_empty()) {
                    conn.execute(change, [message_id])?;
                }
                conn.execute(
                    "UPDATE messages SET folder_id = 3 WHERE id = ?1",
                    [message_id],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        core.record_agent_activity(NewAgentActivity {
            occurred_at: now_ms(),
            agent: "Test agent".into(),
            tool: "run_rule".into(),
            account_id: Some(1),
            folder_id: None,
            items: 1,
            outcome: AgentOutcome::Done,
            action_ids: run.action_ids,
            label_changes: run.label_changes,
            rule_change: None,
        })
        .await
        .unwrap();
        let entry = core.agent_activity(1).await.unwrap()[0].id;

        assert!(core.undo_agent_activity(entry).await.unwrap());
        assert_eq!(mailboxes().await, back);
        let (folder, queued) = core
            .db
            .read(move |conn| {
                let folder =
                    repo::messages::get_row(conn, message_id)?.and_then(|row| row.folder_id);
                let queued: Option<i64> = conn
                    .query_row(
                        "SELECT json_extract(payload, '$.targetFolderId') FROM pending_actions
                 WHERE message_id = ?1 AND kind = 'copy' AND state = 'pending'",
                        [message_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                Ok((folder, queued))
            })
            .await
            .unwrap();
        // The copy that stays stays the main folder.
        assert_eq!(folder, back.last().copied());
        let kept = back.contains(&3);
        assert_eq!(queued, (!kept).then_some(3), "the server follows");
    }
}
