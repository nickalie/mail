//! Accounts whose mail goes out through Microsoft Graph first, as Microsoft
//! refuses their SMTP sign-in (#670), and the sends that wait for the user to
//! allow it. The choice of each device is one row in `app_settings`.
use crate::error::Result;
use crate::models::now_ms;
use rusqlite::{Connection, OptionalExtension, params};

/// SQL over `pending_actions`: the send waits for the user to let the app
/// send through Graph.
pub const WAITS_FOR_PERMISSION: &str =
    "(json_extract(payload, '$.needsSendPermission') IS 1 AND state = 'pending')";

fn key(account_id: i64) -> String {
    format!("graph-send:{account_id}")
}

/// Whether account `account_id` sends through Graph before it tries SMTP.
pub fn preferred(conn: &Connection, account_id: i64) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM app_settings WHERE key = ?1",
            params![key(account_id)],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Remember that account `account_id` sends through Graph first.
pub fn prefer(conn: &Connection, account_id: i64) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO app_settings (key, value) VALUES (?1, '1')",
        params![key(account_id)],
    )?;
    Ok(())
}

/// Account `account_id` tries SMTP first again, as when SMTP took its mail
/// or the account goes.
pub fn forget(conn: &Connection, account_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM app_settings WHERE key = ?1",
        params![key(account_id)],
    )?;
    Ok(())
}

/// Send `action_id`, under way, and the other sends of its account that are
/// due wait for the user's permission, without counting an attempt. They are
/// tried again at `retry_at`, as it may be given on another device. Returns
/// their ids.
pub fn wait(
    conn: &Connection,
    account_id: i64,
    action_id: i64,
    retry_at: i64,
    reason: &str,
) -> Result<Vec<i64>> {
    let mut statement = conn.prepare(
        "UPDATE pending_actions
         SET state = 'pending', not_before = ?3, last_error = ?4,
             payload = json_set(payload, '$.needsSendPermission', json('true'))
         WHERE account_id = ?1 AND kind = 'send'
           AND (id = ?2 OR (state = 'pending' AND (not_before IS NULL OR not_before <= ?5)))
         RETURNING id",
    )?;
    Ok(statement
        .query_map(
            params![account_id, action_id, retry_at, reason, now_ms()],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?)
}

/// Send `action_id` is tried again: it no longer waits for the permission.
pub fn stop_waiting(conn: &Connection, action_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE pending_actions SET payload = json_remove(payload, '$.needsSendPermission')
         WHERE id = ?1",
        params![action_id],
    )?;
    Ok(())
}

/// The user gave the permission: the sends of account `account_id` that wait
/// for it are due now.
pub fn release(conn: &Connection, account_id: i64) -> Result<usize> {
    Ok(conn.execute(
        &format!(
            "UPDATE pending_actions
             SET not_before = ?2, last_error = NULL,
                 payload = json_remove(payload, '$.needsSendPermission')
             WHERE account_id = ?1 AND {WAITS_FOR_PERMISSION}"
        ),
        params![account_id, now_ms()],
    )?)
}

/// The user didn't give the permission: the sends of account `account_id`
/// that wait for it fail, and their drafts stay. One scheduled for a time
/// the user chose keeps waiting in Scheduled, with the reason. Returns the
/// ids of those that failed, with why.
pub fn decline(conn: &Connection, account_id: i64) -> Result<Vec<(i64, Option<String>)>> {
    let mut statement = conn.prepare(&format!(
        "UPDATE pending_actions
         SET state = 'failed', finished_at = ?2,
             payload = json_remove(payload, '$.needsSendPermission')
         WHERE account_id = ?1 AND {WAITS_FOR_PERMISSION}
           AND json_extract(payload, '$.scheduled') IS NOT 1
         RETURNING id, last_error"
    ))?;
    Ok(statement
        .query_map(params![account_id, now_ms()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}
