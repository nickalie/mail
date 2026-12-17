//! The activity log of AI agents using mail through the local MCP server
//! (#237): what each did, never with message content.
use crate::agent_rules::RuleChange;
use crate::error::Result;
use crate::models::{AgentActivity, AgentOutcome};
use rusqlite::{Connection, OptionalExtension, params};

/// Entries kept. The oldest go once there are more.
pub const KEPT: i64 = 500;

/// How long an entry's changes can be undone, as long as done actions are
/// kept.
pub const UNDO_FOR_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// A new entry, before it has an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAgentActivity {
    pub occurred_at: i64,
    pub agent: String,
    pub tool: String,
    pub account_id: Option<i64>,
    pub folder_id: Option<i64>,
    pub items: i64,
    pub outcome: AgentOutcome,
    /// The queued actions that carried out its changes, for undo.
    pub action_ids: Vec<i64>,
    /// The labels it added or removed, for undo.
    pub label_changes: Vec<LabelChange>,
    /// What it did to the rules that sort mail, for undo.
    pub rule_change: Option<RuleChange>,
}

/// A label an agent added to a message or removed from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LabelChange {
    pub message_id: i64,
    pub label_id: i64,
    pub added: bool,
}

/// What undoing an entry takes back.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Undo {
    pub action_ids: Vec<i64>,
    pub label_changes: Vec<LabelChange>,
    pub rule_change: Option<RuleChange>,
}

impl Undo {
    pub fn is_empty(&self) -> bool {
        self.action_ids.is_empty() && self.label_changes.is_empty() && self.rule_change.is_none()
    }
}

/// What an entry did to the rules is kept in `app_settings`, under this and
/// the entry's id.
const RULE_CHANGE_KEY: &str = "agent-undo:";

/// What a sync of rules with Gmail or Outlook did in an entry, as JSON, is
/// kept in `app_settings` under this and the entry's id.
const NOTE_KEY: &str = "rules-sync-log:";

/// Forgets what entries did to the rules once they are gone, undone or too
/// old to undo at `now`, and their notes once they are gone.
pub fn forget_rule_changes(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        &format!(
            "DELETE FROM app_settings
             WHERE key GLOB '{RULE_CHANGE_KEY}*'
               AND key NOT IN (SELECT '{RULE_CHANGE_KEY}' || id FROM agent_activity
                               WHERE undone_at IS NULL AND occurred_at > ?1 - {UNDO_FOR_MS})"
        ),
        params![now],
    )?;
    // A note tells what its entry did, also once it is undone or too old
    // to undo.
    conn.execute(
        &format!(
            "DELETE FROM app_settings
             WHERE key GLOB '{NOTE_KEY}*'
               AND key NOT IN (SELECT '{NOTE_KEY}' || id FROM agent_activity)"
        ),
        [],
    )?;
    Ok(())
}

/// Add `entry`, keeping the newest `KEPT` entries. An account or folder that
/// no longer exists is left out, so the entry stays.
pub fn record(conn: &Connection, entry: &NewAgentActivity) -> Result<()> {
    record_noted(conn, entry, None)
}

/// Add `entry` as [`record`] does, with `note`, what a sync of rules did,
/// which [`note`] gives back.
pub fn record_noted(
    conn: &Connection,
    entry: &NewAgentActivity,
    note: Option<&serde_json::Value>,
) -> Result<()> {
    // Before the entry takes its id, which a cleared one can have had.
    forget_rule_changes(conn, entry.occurred_at)?;
    conn.execute(
        "INSERT INTO agent_activity
           (occurred_at, agent, tool, account_id, folder_id, items, outcome)
         VALUES (?1, ?2, ?3,
                 (SELECT id FROM accounts WHERE id = ?4),
                 (SELECT id FROM folders WHERE id = ?5),
                 ?6, ?7)",
        params![
            entry.occurred_at,
            entry.agent,
            entry.tool,
            entry.account_id,
            entry.folder_id,
            entry.items,
            entry.outcome.as_str(),
        ],
    )?;
    let activity_id = conn.last_insert_rowid();
    for action_id in &entry.action_ids {
        conn.execute(
            "INSERT OR IGNORE INTO agent_activity_actions (activity_id, action_id)
             SELECT ?1, id FROM pending_actions WHERE id = ?2",
            params![activity_id, action_id],
        )?;
    }
    for change in &entry.label_changes {
        conn.execute(
            "INSERT OR IGNORE INTO agent_activity_labels (activity_id, message_id, label_id, added)
             SELECT ?1, m.id, l.id, ?4 FROM messages m, labels l WHERE m.id = ?2 AND l.id = ?3",
            params![
                activity_id,
                change.message_id,
                change.label_id,
                change.added
            ],
        )?;
    }
    if let Some(change) = &entry.rule_change {
        conn.execute(
            "INSERT OR REPLACE INTO app_settings (key, value) VALUES (?1, ?2)",
            params![
                format!("{RULE_CHANGE_KEY}{activity_id}"),
                serde_json::to_string(change)?
            ],
        )?;
    }
    if let Some(note) = note {
        conn.execute(
            "INSERT OR REPLACE INTO app_settings (key, value) VALUES (?1, ?2)",
            params![format!("{NOTE_KEY}{activity_id}"), note.to_string()],
        )?;
    }
    conn.execute(
        "DELETE FROM agent_activity WHERE id NOT IN
           (SELECT id FROM agent_activity ORDER BY occurred_at DESC, id DESC LIMIT ?1)",
        params![KEPT],
    )?;
    forget_rule_changes(conn, entry.occurred_at)
}

/// The newest `limit` entries, newest first, as of `now`.
pub fn list(conn: &Connection, limit: i64, now: i64) -> Result<Vec<AgentActivity>> {
    list_where(conn, Tool::Any, limit, now)
}

/// The newest `limit` entries of tools other than `tool`, newest first, as
/// of `now`.
pub fn list_without(
    conn: &Connection,
    tool: &str,
    limit: i64,
    now: i64,
) -> Result<Vec<AgentActivity>> {
    list_where(conn, Tool::Not(tool), limit, now)
}

/// The newest `limit` entries of tool `tool`, newest first, as of `now`.
pub fn list_tool(
    conn: &Connection,
    tool: &str,
    limit: i64,
    now: i64,
) -> Result<Vec<AgentActivity>> {
    list_where(conn, Tool::Only(tool), limit, now)
}

/// The entries that a list takes, by their tool.
#[derive(Clone, Copy)]
enum Tool<'a> {
    Any,
    Only(&'a str),
    Not(&'a str),
}

/// The note of entry `activity_id`, if it has one.
pub fn note(conn: &Connection, activity_id: i64) -> Result<Option<serde_json::Value>> {
    let json = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = ?1",
            params![format!("{NOTE_KEY}{activity_id}")],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
}

fn list_where(
    conn: &Connection,
    tool: Tool<'_>,
    limit: i64,
    now: i64,
) -> Result<Vec<AgentActivity>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT a.id, a.occurred_at, a.agent, a.tool, a.account_id, a.folder_id, a.items,
                a.outcome, a.undone_at IS NOT NULL,
                a.undone_at IS NULL AND (
                  EXISTS (SELECT 1 FROM agent_activity_actions l
                          JOIN pending_actions p ON p.id = l.action_id
                          WHERE l.activity_id = a.id AND {UNDOABLE})
                  OR (a.occurred_at > ?2 - {UNDO_FOR_MS}
                      AND (EXISTS (SELECT 1 FROM agent_activity_labels c
                                   WHERE c.activity_id = a.id)
                           OR EXISTS (SELECT 1 FROM app_settings s
                                      WHERE s.key = '{RULE_CHANGE_KEY}' || a.id))))
         FROM agent_activity a
         WHERE (?3 IS NULL OR a.tool = ?3) AND (?4 IS NULL OR a.tool != ?4)
         ORDER BY a.occurred_at DESC, a.id DESC LIMIT ?1"
    ))?;
    let (only, not) = match tool {
        Tool::Any => (None, None),
        Tool::Only(tool) => (Some(tool), None),
        Tool::Not(tool) => (None, Some(tool)),
    };
    let rows = stmt.query_map(params![limit, now, only, not], |r| {
        Ok(AgentActivity {
            id: r.get(0)?,
            occurred_at: r.get(1)?,
            agent: r.get(2)?,
            tool: r.get(3)?,
            account_id: r.get(4)?,
            folder_id: r.get(5)?,
            items: r.get(6)?,
            outcome: AgentOutcome::from_column(&r.get::<_, String>(7)?),
            undone: r.get(8)?,
            undoable: r.get(9)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// An action `p` that can still be taken back: queued or done, and not a
/// send. Done ones are kept for a week.
const UNDOABLE: &str = "p.kind != 'send' AND p.state IN ('pending', 'inflight', 'done')";

/// What undoing entry `activity_id` at `now` takes back: nothing once it's
/// undone, or once its changes are too old.
pub fn undoable(conn: &Connection, activity_id: i64, now: i64) -> Result<Undo> {
    let mut stmt = conn.prepare(&format!(
        "SELECT p.id FROM agent_activity a
         JOIN agent_activity_actions l ON l.activity_id = a.id
         JOIN pending_actions p ON p.id = l.action_id
         WHERE a.id = ?1 AND a.undone_at IS NULL AND {UNDOABLE}
         ORDER BY p.id"
    ))?;
    let action_ids = stmt
        .query_map(params![activity_id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stmt = conn.prepare(&format!(
        "SELECT c.message_id, c.label_id, c.added FROM agent_activity a
         JOIN agent_activity_labels c ON c.activity_id = a.id
         WHERE a.id = ?1 AND a.undone_at IS NULL AND a.occurred_at > ?2 - {UNDO_FOR_MS}
         ORDER BY c.label_id, c.message_id"
    ))?;
    let label_changes = stmt
        .query_map(params![activity_id, now], |r| {
            Ok(LabelChange {
                message_id: r.get(0)?,
                label_id: r.get(1)?,
                added: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // A change that a newer version of the app wrote another way can't be
    // taken back.
    let rule_change = conn
        .query_row(
            &format!(
                "SELECT s.value FROM agent_activity a
                 JOIN app_settings s ON s.key = '{RULE_CHANGE_KEY}' || a.id
                 WHERE a.id = ?1 AND a.undone_at IS NULL AND a.occurred_at > ?2 - {UNDO_FOR_MS}"
            ),
            params![activity_id, now],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|json| serde_json::from_str(&json).ok());
    Ok(Undo {
        action_ids,
        label_changes,
        rule_change,
    })
}

/// Marks entry `activity_id` undone at `now`, and gives what to take back:
/// nothing when there's nothing left to undo, so an entry is undone once.
pub fn claim_undo(conn: &Connection, activity_id: i64, now: i64) -> Result<Undo> {
    let undo = undoable(conn, activity_id, now)?;
    if !undo.is_empty() {
        conn.execute(
            "UPDATE agent_activity SET undone_at = ?2 WHERE id = ?1",
            params![activity_id, now],
        )?;
    }
    Ok(undo)
}

/// Gives back a claim whose undo didn't happen.
pub fn release_undo(conn: &Connection, activity_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE agent_activity SET undone_at = NULL WHERE id = ?1",
        params![activity_id],
    )?;
    Ok(())
}

/// Deletes the entries of tools other than `tool`, as of `now`. The entries
/// of `tool` keep their notes and, while they can be undone, their changes.
pub fn clear_without(conn: &Connection, tool: &str, now: i64) -> Result<()> {
    conn.execute("DELETE FROM agent_activity WHERE tool != ?1", params![tool])?;
    forget_rule_changes(conn, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testutil;

    fn entry(occurred_at: i64, account_id: Option<i64>) -> NewAgentActivity {
        NewAgentActivity {
            occurred_at,
            agent: "Test agent".into(),
            tool: "search_messages".into(),
            account_id,
            folder_id: None,
            items: 3,
            outcome: AgentOutcome::Done,
            action_ids: Vec::new(),
            label_changes: Vec::new(),
            rule_change: None,
        }
    }

    #[test]
    fn the_log_keeps_the_newest_entries() {
        let conn = testutil::conn();
        for at in 0..KEPT + 5 {
            record(&conn, &entry(at, None)).unwrap();
        }
        let entries = list(&conn, KEPT + 10, 10).unwrap();
        assert_eq!(entries.len() as i64, KEPT);
        assert_eq!(entries[0].occurred_at, KEPT + 4);
        assert_eq!(entries.last().unwrap().occurred_at, 5);
        assert_eq!(entries[0].items, 3);
        assert_eq!(entries[0].outcome, AgentOutcome::Done);
        clear_without(&conn, "rules-sync", 10).unwrap();
        assert!(list(&conn, 10, 10).unwrap().is_empty());
    }

    #[test]
    fn entries_outlive_their_account() {
        let conn = testutil::conn();
        testutil::seed_account(&conn);
        record(&conn, &entry(1, Some(1))).unwrap();
        // An account that never existed is left out rather than failing.
        record(&conn, &entry(2, Some(4242))).unwrap();
        conn.execute("DELETE FROM accounts WHERE id = 1", [])
            .unwrap();
        let entries = list(&conn, 10, 10).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry.account_id.is_none()));
    }

    #[test]
    fn an_entry_is_undone_through_the_actions_it_queued() {
        let conn = testutil::conn();
        testutil::seed_account(&conn);
        let action = |kind: &str, state: &str| {
            conn.execute(
                "INSERT INTO pending_actions (account_id, kind, state, created_at, finished_at)
                 VALUES (1, ?1, ?2, 0, 0)",
                params![kind, state],
            )
            .unwrap();
            conn.last_insert_rowid()
        };
        let archived = action("archive", "done");
        let failed = action("archive", "failed");
        let mut archive = entry(1, Some(1));
        // An action that doesn't exist is left out.
        archive.action_ids = vec![archived, failed, 4242];
        record(&conn, &archive).unwrap();
        record(&conn, &entry(2, Some(1))).unwrap();

        let entries = list(&conn, 10, 10).unwrap();
        assert!(!entries[0].undoable, "a read changes nothing");
        assert!(entries[1].undoable && !entries[1].undone);
        let id = entries[1].id;
        assert_eq!(undoable(&conn, id, 10).unwrap().action_ids, [archived]);

        assert_eq!(claim_undo(&conn, id, 10).unwrap().action_ids, [archived]);
        let undone = &list(&conn, 10, 10).unwrap()[1];
        assert!(undone.undone && !undone.undoable);
        assert!(claim_undo(&conn, id, 10).unwrap().is_empty(), "undone once");
        release_undo(&conn, id).unwrap();
        assert!(list(&conn, 10, 10).unwrap()[1].undoable);

        // Done actions are cleared after a week, and their entry with them.
        let mut trash = entry(3, Some(1));
        trash.action_ids = vec![action("trash", "done")];
        record(&conn, &trash).unwrap();
        assert!(list(&conn, 10, 10).unwrap()[0].undoable);
        crate::db::repo::actions::gc(&conn, i64::MAX).unwrap();
        assert!(!list(&conn, 10, 10).unwrap()[0].undoable);
    }

    #[test]
    fn a_note_goes_with_its_entry() {
        let conn = testutil::conn();
        let kept = serde_json::json!({ "kind": "deleted", "name": "Bills" });
        let noted = |at| {
            record_noted(&conn, &entry(at, None), Some(&kept)).unwrap();
            list(&conn, 1, at).unwrap()[0].id
        };
        let key_count = || -> i64 {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM app_settings WHERE key GLOB '{NOTE_KEY}*'"),
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        let id = noted(100);
        assert_eq!(note(&conn, id).unwrap(), Some(kept.clone()));
        assert_eq!(
            list_tool(&conn, "search_messages", 10, 100).unwrap().len(),
            1
        );
        assert!(list_tool(&conn, "rules-sync", 10, 100).unwrap().is_empty());
        // Undone, it keeps its note.
        claim_undo(&conn, id, 100).unwrap();
        forget_rule_changes(&conn, 100).unwrap();
        assert_eq!(note(&conn, id).unwrap(), Some(kept.clone()));
        // Too old to undo, it keeps it.
        forget_rule_changes(&conn, 100 + UNDO_FOR_MS).unwrap();
        assert_eq!(note(&conn, id).unwrap(), Some(kept.clone()));
        // With the entries that go.
        let id = noted(200);
        conn.execute("DELETE FROM agent_activity WHERE id = ?1", params![id])
            .unwrap();
        record(&conn, &entry(201, None)).unwrap();
        assert_eq!(note(&conn, id).unwrap(), None);
        noted(300);
        // Entry 100 and entry 300 keep theirs.
        assert_eq!(key_count(), 2);
        clear_without(&conn, "rules-sync", 300).unwrap();
        assert_eq!(key_count(), 0);
    }

    #[test]
    fn the_agents_log_leaves_out_one_tool() {
        let conn = testutil::conn();
        let note = serde_json::json!({ "kind": "deleted", "name": "Bills" });
        let mut synced = entry(1, None);
        synced.tool = "rules-sync".into();
        synced.rule_change = Some(RuleChange::Reordered {
            before: vec![1, 2],
            after: vec![2, 1],
        });
        record_noted(&conn, &synced, Some(&note)).unwrap();
        record(&conn, &entry(2, None)).unwrap();
        let tools = |entries: Vec<AgentActivity>| {
            entries
                .into_iter()
                .map(|entry| entry.tool)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tools(list_without(&conn, "rules-sync", 10, 3).unwrap()),
            ["search_messages"]
        );
        assert_eq!(
            tools(list(&conn, 10, 3).unwrap()),
            ["search_messages", "rules-sync"]
        );
        // A clear of the other entries keeps the entry, its note and its
        // undo.
        clear_without(&conn, "rules-sync", 3).unwrap();
        let kept = list(&conn, 10, 3).unwrap();
        assert_eq!(tools(kept.clone()), ["rules-sync"]);
        assert!(kept[0].undoable);
        assert_eq!(super::note(&conn, kept[0].id).unwrap(), Some(note));
    }

    #[test]
    fn label_changes_are_undone_for_a_week() {
        let conn = testutil::conn();
        testutil::seed_account(&conn);
        let (_, message) = testutil::seed_message(&conn, "a@example.com", "Hello", false);
        conn.execute(
            "INSERT INTO labels (id, name, keyword) VALUES (7, 'Later', 'later')",
            [],
        )
        .unwrap();
        let mut labelled = entry(100, Some(1));
        labelled.label_changes = vec![
            LabelChange {
                message_id: message,
                label_id: 7,
                added: true,
            },
            // A label or message that doesn't exist is left out.
            LabelChange {
                message_id: message,
                label_id: 4242,
                added: false,
            },
        ];
        record(&conn, &labelled).unwrap();
        let id = list(&conn, 1, 100).unwrap()[0].id;

        let week_later = 100 + UNDO_FOR_MS;
        assert!(list(&conn, 1, week_later - 1).unwrap()[0].undoable);
        assert!(!list(&conn, 1, week_later).unwrap()[0].undoable);
        assert!(claim_undo(&conn, id, week_later).unwrap().is_empty());
        let undo = claim_undo(&conn, id, 200).unwrap();
        assert_eq!(
            undo.label_changes,
            [LabelChange {
                message_id: message,
                label_id: 7,
                added: true,
            }]
        );
        assert!(list(&conn, 1, 200).unwrap()[0].undone);
    }
}
