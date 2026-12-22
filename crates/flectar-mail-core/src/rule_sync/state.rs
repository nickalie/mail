//! What the sync of an account's rules with Gmail or Outlook knows between
//! passes: one JSON value in `app_settings` for each account, under
//! [`KEY`] and the account's id. The rules themselves stay in `mail_rules`.

use crate::error::Result;
use crate::models::ReadOnlyWhy;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The key of an account's state is this and the account's id.
pub const KEY: &str = "rules-sync:";
/// The key of the mark that the user turned the sync of an account off on
/// this device is this and the account's id. While the mark is there, the
/// one-way push does not ask to put rules on the server.
pub const OFF_KEY: &str = "rules-sync-off:";
/// The form of the state this code writes and reads.
pub const VERSION: u32 = 1;

/// The server that keeps an account's synced rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncProvider {
    Gmail,
    Outlook,
}

/// Who made a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    /// The app put the rule on the server.
    App,
    /// The rule came from the server.
    Server,
    /// The first sync found the rule on both sides.
    Merged,
}

/// The parts of a rule that the server can't keep, which the app puts back
/// on the rule after an edit on the server.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Local {
    /// The rule's name. Gmail filters have no names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Inbox tabs of the rule's Show in actions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<String>,
    /// Stop here. Gmail runs every filter that matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<bool>,
    /// On or off. Gmail filters can't be off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// A rule and the one server item it syncs with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    /// The rule in `mail_rules`. A rule that is gone is a delete that the
    /// server doesn't have yet.
    pub rule_id: i64,
    /// The id of the Gmail filter or the Outlook rule.
    pub server_id: String,
    /// The canonical server item when the two sides last agreed.
    pub server: Value,
    /// The digest of the rule's synced fields when the two sides last
    /// agreed.
    pub rule: String,
    #[serde(default)]
    pub local: Local,
    pub origin: Origin,
    /// Milliseconds since the epoch.
    pub synced_at: i64,
    /// The place of the Outlook rule (its `sequence`) when the two sides
    /// last agreed on the order. None for Gmail, which has no order, and
    /// for an order not agreed yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<i64>,
    /// The place that a move of the app gives the Outlook rule, until
    /// Outlook has it. A pass that stops before all the moves of an order
    /// are done leaves the rest here, and the next pass completes them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving: Option<i64>,
}

/// A server item that rules can't express. The server keeps running it,
/// and the app never changes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnly {
    pub server_id: String,
    /// The item as the server gave it.
    pub item: Value,
    pub why: ReadOnlyWhy,
    /// Its place among the server's items, from 0.
    pub place: usize,
}

/// What the sync of one account knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub v: u32,
    pub provider: SyncProvider,
    /// The account's address, which tells this account from a later one
    /// with the same id.
    pub email: String,
    /// When a list of the server's items last succeeded, in milliseconds
    /// since the epoch. 0 for never.
    #[serde(default)]
    pub last_ok_at: i64,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub read_only: Vec<ReadOnly>,
    /// The item that a write was making when it stopped.
    #[serde(default)]
    pub pending: Option<Value>,
    /// The ids of server items that the app must still delete: those of
    /// deleted rules, and those that a new item replaced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub doomed: Vec<String>,
    /// The rules whose new Outlook rule Outlook refused at the last try.
    /// They have no place in the order until Outlook takes them, so that
    /// their place doesn't move the other rules at each pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<i64>,
}

impl State {
    /// The state of an account that has not synced yet.
    pub fn new(provider: SyncProvider, email: &str) -> Self {
        Self {
            v: VERSION,
            provider,
            email: email.to_owned(),
            last_ok_at: 0,
            links: Vec::new(),
            read_only: Vec::new(),
            pending: None,
            doomed: Vec::new(),
            refused: Vec::new(),
        }
    }
}

fn key(account_id: i64) -> String {
    format!("{KEY}{account_id}")
}

/// Whether two addresses are the same, case aside.
fn same_address(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// The state of account `account_id`, whose address is `email`, as it syncs
/// with `provider`. None when there is none, or when the state is for
/// another address or provider, or in a form that this code can't read: the
/// next sync then starts again with a first merge, which loses no rule.
pub fn read(
    conn: &Connection,
    account_id: i64,
    provider: SyncProvider,
    email: &str,
) -> Result<Option<State>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = ?1",
            params![key(account_id)],
            |row| row.get(0),
        )
        .optional()?;
    let Some(json) = json else {
        return Ok(None);
    };
    let state = match serde_json::from_str::<State>(&json) {
        Ok(state) => state,
        Err(error) => {
            tracing::warn!(account_id, %error, "rules sync: the state can't be read");
            return Ok(None);
        }
    };
    if state.v != VERSION || state.provider != provider || !same_address(&state.email, email) {
        return Ok(None);
    }
    Ok(Some(state))
}

/// Keeps `state` as account `account_id`'s.
pub fn write(conn: &Connection, account_id: i64, state: &State) -> Result<()> {
    conn.execute(
        "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key(account_id), serde_json::to_string(state)?],
    )?;
    Ok(())
}

/// Keeps `state` as account `account_id`'s, in place of the one there. False,
/// and keeps nothing, when there is none: the sync stopped since.
pub fn replace(conn: &Connection, account_id: i64, state: &State) -> Result<bool> {
    let replaced = conn.execute(
        "UPDATE app_settings SET value = ?2 WHERE key = ?1",
        params![key(account_id), serde_json::to_string(state)?],
    )?;
    Ok(replaced > 0)
}

/// Forgets account `account_id`'s state, as when the account goes or its
/// sync stops.
pub fn delete(conn: &Connection, account_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM app_settings WHERE key = ?1",
        params![key(account_id)],
    )?;
    Ok(())
}

/// Forgets the state of every account, as when the rules here are not all as
/// the sync left them: a link to a rule that is gone reads as a delete by the
/// user. The next sync of each account is a first merge, which deletes no
/// server item for a rule that is gone. The marks of [`OFF_KEY`] stay.
pub fn delete_all(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM app_settings WHERE substr(key, 1, length(?1)) = ?1",
        params![KEY],
    )?;
    Ok(())
}

/// Whether the user turned the sync of account `account_id` off on this
/// device, and did not turn it on again.
pub fn is_off(conn: &Connection, account_id: i64) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM app_settings WHERE key = ?1",
            params![format!("{OFF_KEY}{account_id}")],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Keeps or forgets the mark that the user turned the sync of account
/// `account_id` off on this device.
pub fn set_off(conn: &Connection, account_id: i64, off: bool) -> Result<()> {
    let key = format!("{OFF_KEY}{account_id}");
    if off {
        conn.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, '1')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key],
        )?;
    } else {
        conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
