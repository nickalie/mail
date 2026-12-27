//! How complete the mail on this device is, for the lists that AI agents
//! get. A list holds only the mail that sync stored, and nothing in it shows
//! that more mail is on its way.

use crate::Core;
use crate::db::repo;
use crate::error::{CoreError, Result};
use crate::models::{MailProtocol, now_ms, roles};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;

/// If the mail of an account is complete on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageState {
    /// All mail is here that the server had at `MailCoverage::caught_up_at`,
    /// as far back as the mail history of the account goes.
    UpToDate,
    /// More mail can be on its way. An account starts in this state each time
    /// the app starts, until its first check is complete.
    Syncing,
    Unknown(CoverageProblem),
}

/// Why it is not known if the mail is complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageProblem {
    /// The user must sign in again.
    SignIn,
    /// The last check failed, for example because the device is offline.
    CheckFailed,
    /// The server asked the app to wait before the next check.
    ServerWait,
    /// This device does not sync one of the folders, or the server refused
    /// to sync it.
    FolderNotSynced,
}

/// How complete the mail of one account is in some of its folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailCoverage {
    pub account_id: i64,
    pub state: CoverageState,
    /// See `Account::caught_up_at`.
    pub caught_up_at: Option<i64>,
    /// The start of the mail history of the account, in milliseconds since
    /// the epoch. Older mail can be only on the server. `None` when the
    /// account keeps all its mail here.
    pub history_from: Option<i64>,
    /// `None` when the Inbox is not one of the folders. Else the number of
    /// its unread messages that are only on the server, if that is known.
    pub inbox_server_only_unread: Option<Option<i64>>,
}

impl Core {
    /// How complete the mail of the account `account_id` is in `folder_ids`,
    /// for an agent that can read the folders `readable`.
    ///
    /// Read this before the mail that it describes. If the sync ends between
    /// the two, the answer is then too careful, and not wrong.
    pub async fn agent_mail_coverage(
        &self,
        account_id: i64,
        folder_ids: Vec<i64>,
        readable: Vec<i64>,
    ) -> Result<MailCoverage> {
        let caught_up_before_start = self.caught_up_before_start.get(&account_id).copied();
        self.db
            .read(move |conn| {
                coverage(
                    conn,
                    account_id,
                    &folder_ids,
                    &readable.into_iter().collect(),
                    caught_up_before_start,
                    now_ms(),
                )
            })
            .await
    }
}

/// Whether `host` is the IMAP server of Gmail.
pub(crate) fn is_gmail_imap(host: &str) -> bool {
    ["imap.gmail.com", "imap.googlemail.com"]
        .iter()
        .any(|gmail| host.eq_ignore_ascii_case(gmail))
}

fn coverage(
    conn: &Connection,
    account_id: i64,
    folder_ids: &[i64],
    readable: &HashSet<i64>,
    caught_up_before_start: Option<i64>,
    now: i64,
) -> Result<MailCoverage> {
    let all_folders = repo::folders::list(conn, Some(account_id))?;
    let folders = all_folders
        .iter()
        .filter(|folder| folder_ids.contains(&folder.id))
        .collect::<Vec<_>>();
    let inbox = folders
        .iter()
        .find(|folder| folder.role.as_deref() == Some(roles::INBOX))
        .map(|folder| folder.id);
    let Some(account) = repo::accounts::get(conn, account_id)? else {
        // Mail on this device has no server, so nothing is missing.
        if repo::local::id(conn)? == Some(account_id) {
            return Ok(MailCoverage {
                account_id,
                state: CoverageState::UpToDate,
                caught_up_at: None,
                history_from: None,
                inbox_server_only_unread: inbox.map(|_| Some(0)),
            });
        }
        return Err(CoreError::NotFound(format!("account {account_id}")));
    };
    let protocol = account.mail_protocol;
    let config = repo::accounts::get_config(conn, account_id)?
        .ok_or_else(|| CoreError::NotFound(format!("account {account_id}")))?;
    let settings = config.settings;
    let history_from = settings.mail_history.cutoff_ms_at(now);

    // An IMAP account does not sync All Mail. It usually repeats the mail of
    // the other folders, but on Gmail archived mail with no label is only
    // there.
    let all_mail = |folder: &repo::folders::Folder| {
        protocol == MailProtocol::Imap && folder.role.as_deref() == Some(roles::ALL)
    };
    let gmail = is_gmail_imap(&config.incoming_host);
    let refused = repo::folders::sync_refusals(conn, Some(account_id))?;
    let (synced, left_out): (Vec<_>, Vec<_>) = folders.iter().copied().partition(|folder| {
        !all_mail(folder)
            && repo::folders::syncs(folder, &settings.unsynced_folders)
            && !refused.contains_key(&folder.id)
    });
    let folder_not_synced = left_out
        .iter()
        .any(|folder| folders.len() == 1 || gmail || !all_mail(folder));

    let downloading = || -> Result<bool> {
        Ok(match protocol {
            MailProtocol::Gmail => {
                let state = repo::gmail::state(conn, account_id)?;
                !state.backfill_done || state.history_page_token.is_some()
            }
            MailProtocol::Imap => {
                // A row without attempts is another copy of a message that is
                // here. The sync gets it only if it wants it: its time is 0
                // then (`repo::sync_failures::want_copies`).
                let mut failed = conn.prepare(
                    "SELECT 1 FROM sync_failures WHERE stage = 'header' AND folder_id = ?1
                       AND (attempts > 0 OR next_retry_at = 0)",
                )?;
                let mut waits = false;
                for folder in &synced {
                    // New mail up to UIDNEXT is still to read, or a message
                    // that did not download is tried again.
                    waits |= !folder.backfill_done
                        || folder
                            .uidnext
                            .is_some_and(|next| folder.last_seen_uid.saturating_add(1) < next)
                        || failed.exists(params![folder.id])?;
                }
                waits
            }
            // A folder that syncs again has no complete history until a pass
            // listed it.
            MailProtocol::Jmap => {
                synced.iter().any(|folder| !folder.backfill_done)
                    || conn
                        .query_row(
                            "SELECT email_state FROM jmap_sync_state WHERE account_id = ?1",
                            params![account_id],
                            |row| row.get::<_, Option<String>>(0),
                        )
                        .optional()?
                        .flatten()
                        .is_none()
            }
            // Graph keeps the state of its folders as Exchange does.
            MailProtocol::Exchange | MailProtocol::Graph => {
                repo::ews::synced_folders(conn, account_id)?
                    .iter()
                    .filter(|state| synced.iter().any(|folder| folder.id == state.id))
                    .any(|state| state.item_state.is_none() || state.listing)
            }
            // A message that did not download, or that the mail history
            // now goes back to, is still on the server.
            MailProtocol::Pop3 => {
                repo::pop3::sync_state(conn, account_id)?
                    .first_synced_at
                    .is_none()
                    || repo::pop3::wants_mail(conn, account_id, history_from)?
            }
            MailProtocol::Local => false,
        })
    };
    // The stored state and time can come from before the app started.
    let checked_since_start =
        account.caught_up_at.is_some() && account.caught_up_at != caught_up_before_start;
    let state = match account.sync_state.as_str() {
        "needs_reauth" => CoverageState::Unknown(CoverageProblem::SignIn),
        "throttled" => CoverageState::Unknown(CoverageProblem::ServerWait),
        "syncing" => CoverageState::Syncing,
        "idle" if !checked_since_start || downloading()? => CoverageState::Syncing,
        "idle" if folder_not_synced => CoverageState::Unknown(CoverageProblem::FolderNotSynced),
        "idle" => CoverageState::UpToDate,
        _ => CoverageState::Unknown(CoverageProblem::CheckFailed),
    };

    // A message only on the server can be in a folder that the agent cannot
    // read, and the count would tell of it. Gmail and JMAP file a message in
    // more than one folder. What is in Spam or Trash is not in the Inbox too,
    // and Gmail's All Mail has every message.
    let can_tell_of_hidden_mail = matches!(protocol, MailProtocol::Gmail | MailProtocol::Jmap)
        && all_folders.iter().any(|folder| {
            !readable.contains(&folder.id)
                && match folder.role.as_deref() {
                    Some(roles::SPAM | roles::TRASH) => false,
                    Some(roles::ALL) => protocol != MailProtocol::Gmail,
                    _ => true,
                }
        });
    // The stored count is from the last complete check.
    let count_is_current = state == CoverageState::UpToDate && !can_tell_of_hidden_mail;
    let inbox_server_only_unread = match inbox {
        Some(inbox) if count_is_current => Some(repo::folders::server_only_unseen(conn, &[inbox])?),
        Some(_) => Some(None),
        None => None,
    };
    Ok(MailCoverage {
        account_id,
        state,
        caught_up_at: account.caught_up_at,
        history_from,
        inbox_server_only_unread,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testutil;

    const CAUGHT_UP: i64 = 1_797_000_000_000;

    fn account(protocol: &str) -> Connection {
        let conn = testutil::conn();
        testutil::seed_account(&conn);
        conn.execute_batch(&format!(
            "UPDATE accounts SET mail_protocol = '{protocol}',
                provider = CASE '{protocol}' WHEN 'gmail' THEN 'gmail'
                    WHEN 'graph' THEN 'microsoft' ELSE 'generic' END,
                auth_kind = IIF('{protocol}' = 'graph', 'oauth2', auth_kind),
                ews_url = IIF('{protocol}' = 'exchange', 'https://mail.example/ews', ''),
                sync_state = 'idle', caught_up_at = {CAUGHT_UP};
             UPDATE folders SET role = 'inbox', backfill_done = 1, server_only_unseen = 3
             WHERE id = 1;"
        ))
        .unwrap();
        conn
    }

    fn inbox_coverage(conn: &Connection) -> MailCoverage {
        coverage(conn, 1, &[1], &HashSet::from([1]), None, CAUGHT_UP).unwrap()
    }

    /// Each protocol has its own record of a download that is not complete.
    #[test]
    fn an_idle_account_still_syncs_until_its_history_is_here() {
        for (protocol, downloading, done) in [
            (
                "gmail",
                "INSERT INTO gmail_sync_state (account_id, backfill_done, updated_at)
                 VALUES (1, 0, 0)",
                "UPDATE gmail_sync_state SET backfill_done = 1",
            ),
            (
                "gmail",
                "INSERT INTO gmail_sync_state (account_id, backfill_done, history_page_token,
                    updated_at) VALUES (1, 1, 'next', 0)",
                "UPDATE gmail_sync_state SET history_page_token = NULL",
            ),
            (
                "imap",
                "UPDATE folders SET backfill_done = 0",
                "UPDATE folders SET backfill_done = 1",
            ),
            (
                "imap",
                "UPDATE folders SET uidnext = 20, last_seen_uid = 9",
                "UPDATE folders SET last_seen_uid = 19",
            ),
            (
                "imap",
                "INSERT INTO sync_failures (account_id, stage, folder_id, uid, next_retry_at,
                    last_error, created_at, updated_at)
                 VALUES (1, 'header', 1, 7, 1, 'cut short', 0, 0)",
                "DELETE FROM sync_failures",
            ),
            (
                "jmap",
                "UPDATE folders SET jmap_id = 'inbox';
                 INSERT INTO jmap_sync_state (account_id) VALUES (1)",
                "UPDATE jmap_sync_state SET email_state = 's1'",
            ),
            (
                "jmap",
                "UPDATE folders SET jmap_id = 'inbox', backfill_done = 0;
                 INSERT INTO jmap_sync_state (account_id, email_state) VALUES (1, 's1')",
                "UPDATE folders SET backfill_done = 1",
            ),
            (
                "exchange",
                "UPDATE folders SET ews_id = 'inbox', ews_item_state = 's1', ews_listing = 1",
                "UPDATE folders SET ews_listing = 0",
            ),
            (
                "graph",
                "UPDATE folders SET ews_id = 'inbox', ews_listing = 1",
                "UPDATE folders SET ews_item_state = 's1', ews_listing = 0",
            ),
            (
                "pop3",
                "INSERT INTO pop3_sync_state (account_id) VALUES (1)",
                "UPDATE pop3_sync_state SET first_synced_at = 1",
            ),
            (
                "pop3",
                "INSERT INTO pop3_sync_state (account_id, first_synced_at) VALUES (1, 1);
                 INSERT INTO pop3_uidls (account_id, uidl, state, size, attempts)
                 VALUES (1, 'too-large', 'failed', 1, 1)",
                "UPDATE pop3_uidls SET missing_since = 1",
            ),
        ] {
            let conn = account(protocol);
            conn.execute_batch(downloading).unwrap();
            let before = inbox_coverage(&conn);
            assert_eq!(before.state, CoverageState::Syncing, "{protocol}");
            assert_eq!(before.inbox_server_only_unread, Some(None), "{protocol}");
            conn.execute_batch(done).unwrap();
            let after = inbox_coverage(&conn);
            assert_eq!(after.state, CoverageState::UpToDate, "{protocol}");
            assert_eq!(after.inbox_server_only_unread, Some(Some(3)), "{protocol}");
        }
    }

    /// Another copy of a message that is here is no mail to wait for, until
    /// the message leaves its folder and the sync wants the copy.
    #[test]
    fn another_copy_of_a_message_counts_only_when_the_sync_wants_it() {
        let conn = account("imap");
        repo::sync_failures::note_copy(&conn, 1, 7, "one@test.dev").unwrap();
        assert_eq!(inbox_coverage(&conn).state, CoverageState::UpToDate);
        repo::sync_failures::want_copies(&conn, 1, &["one@test.dev".into()]).unwrap();
        assert_eq!(inbox_coverage(&conn).state, CoverageState::Syncing);
    }

    /// A POP3 message older than the mail history is on the server only.
    /// When the user makes the history longer, the account syncs until the
    /// next session gets that message.
    #[test]
    fn a_longer_mail_history_waits_for_the_pop3_mail_it_now_includes() {
        let conn = account("pop3");
        let year_before = CAUGHT_UP - 365 * 24 * 3600 * 1000;
        conn.execute_batch(&format!(
            "INSERT INTO pop3_sync_state (account_id, first_synced_at) VALUES (1, 1);
             INSERT INTO pop3_uidls (account_id, uidl, state, size, sent_at, attempts)
             VALUES (1, 'old', 'skipped', 1, {year_before}, 0)"
        ))
        .unwrap();
        assert_eq!(inbox_coverage(&conn).state, CoverageState::UpToDate);
        let mut settings = repo::accounts::get_config(&conn, 1)
            .unwrap()
            .unwrap()
            .settings;
        settings.mail_history = crate::models::MailHistory::All;
        repo::accounts::set_settings(&conn, 1, &settings).unwrap();
        assert_eq!(inbox_coverage(&conn).state, CoverageState::Syncing);
    }

    /// An IMAP account does not sync All Mail. Only on Gmail does All Mail
    /// have mail that no other folder has.
    #[test]
    fn all_mail_counts_only_where_it_has_its_own_mail() {
        for (host, account_state) in [
            ("imap.example", CoverageState::UpToDate),
            (
                "imap.gmail.com",
                CoverageState::Unknown(CoverageProblem::FolderNotSynced),
            ),
        ] {
            let conn = account("imap");
            conn.execute_batch(&format!(
                "UPDATE accounts SET incoming_host = '{host}';
                 INSERT INTO folders (id, account_id, path, role) VALUES (2, 1, 'All', 'all')"
            ))
            .unwrap();
            let readable = HashSet::from([1, 2]);
            let state = |folders: &[i64]| {
                coverage(&conn, 1, folders, &readable, None, CAUGHT_UP)
                    .unwrap()
                    .state
            };
            assert_eq!(state(&[1, 2]), account_state, "{host}");
            assert_eq!(
                state(&[2]),
                CoverageState::Unknown(CoverageProblem::FolderNotSynced),
                "{host}"
            );
        }
    }
}
