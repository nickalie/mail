//! The removal of the old plaintext copies of protected Gmail messages.
//!
//! From 2026-12-09 to the merge of upstream at 318e5461, this fork kept the
//! MIME from before mail security of each signed or encrypted Gmail message
//! that it sent with files. The copy is `gmail-sent-<message id>.eml` in the
//! mail folder of the account. The send now keeps no such copy. This removes
//! the old ones behind the start of the app, and makes each message the same
//! as one that the send stores now.
//!
//! For each message, the cached files go first. Then one transaction forgets
//! the copy, and the copy goes last. Thus a stop at any point leaves a copy
//! for the next start to find. A row in `app_settings` ends the work for the
//! profile when no copy stays.
//!
//! A copy that a message refers to stays while it can be the only readable
//! form of the message: Gmail does not have the message, or GnuPG does not
//! have the secret key that decrypts it. A copy that no message refers to
//! goes with no key check, unless Gmail does not have its message yet.

use crate::Core;
use crate::config::Paths;
use crate::db::repo;
use crate::error::{CoreError, Result};
use crate::events::CoreEvent;
use crate::mail_security::{Gpg, MailSecurity};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long after the app starts the removal starts, so that the first
/// screens and the first sync come first.
const FIRST_AFTER: Duration = Duration::from_secs(30);
/// The key in `app_settings` of a profile that has no copy left.
const DONE: &str = "gmail-sent-copies-removed";

/// The message id in the name of a copy. None for the name of another file.
fn copy_id(name: &OsStr) -> Option<i64> {
    let digits = name
        .to_str()?
        .strip_prefix("gmail-sent-")?
        .strip_suffix(".eml")?;
    let id: i64 = digits.parse().ok()?;
    (id > 0 && id.to_string() == digits).then_some(id)
}

/// Whether `path` names a copy directly in `dir`. A symbolic link is not a
/// copy. A copy that is gone still is one, as its message must forget it.
async fn is_copy_in(dir: &Path, path: &Path) -> bool {
    let (Some(name), Some(parent)) = (path.file_name(), path.parent()) else {
        return false;
    };
    if copy_id(name).is_none() {
        return false;
    }
    let same_folder = parent == dir
        || matches!(
            (tokio::fs::canonicalize(parent).await, tokio::fs::canonicalize(dir).await),
            (Ok(parent), Ok(dir)) if parent == dir
        );
    same_folder
        && match tokio::fs::symlink_metadata(path).await {
            Ok(file) => file.is_file(),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        }
}

/// Whether Gmail has message `id` as sent. If not, for example while its send
/// waits, the copy can be the only one.
fn is_on_gmail(conn: &Connection, id: i64) -> Result<bool> {
    let sql = format!(
        "SELECT EXISTS(
            SELECT 1 FROM messages m
            WHERE m.id = ?1 AND m.is_draft = 0 AND COALESCE(m.gm_msgid, '') <> ''
              AND NOT EXISTS (SELECT 1 FROM pending_actions pa
                              WHERE pa.message_id = m.id AND {}))",
        repo::actions::WAITING_SEND
    );
    Ok(conn.query_row(&sql, [id], |row| row.get(0))?)
}

/// The key that Gmail's copy of message `id` of account `account_id` was
/// encrypted to for the sender: the one that its send names. None when the
/// send only signed the message. The app forgets a send some time after it is
/// done. Then this is the key of the account, as the message can be encrypted.
fn sender_key(conn: &Connection, account_id: i64, id: i64) -> Result<Option<String>> {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM pending_actions
             WHERE message_id = ?1 AND kind = 'send' ORDER BY id DESC LIMIT 1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    let sent = payload
        .and_then(|payload| serde_json::from_str::<serde_json::Value>(&payload).ok())
        .and_then(|mut payload| {
            serde_json::from_value::<MailSecurity>(payload.get_mut("mailSecurity")?.take()).ok()
        })
        // Mail security was on, as the send kept a copy.
        .filter(MailSecurity::enabled);
    if let Some(sent) = sent {
        return Ok(sent.require_encryption.then_some(sent.signing_fingerprint));
    }
    let account = repo::accounts::get_config(conn, account_id)?;
    Ok(Some(account.map_or_else(String::new, |account| {
        account.settings.security.signing_fingerprint
    })))
}

/// A time in seconds at which message `id` was not encrypted yet, or just then:
/// the earliest of its dates. Zero until Gmail gave its date, as the date of
/// the app alone can be from after a send that it tried again.
fn sent_at(conn: &Connection, id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MIN(date, internal_date), 0) / 1000 FROM messages WHERE id = ?1",
        [id],
        |row| row.get(0),
    )?)
}

/// The messages with a `raw_path` that can name a copy, with that path. Only
/// those of `account_id`, when given.
fn references(conn: &Connection, account_id: Option<i64>) -> Result<Vec<(i64, String)>> {
    Ok(conn
        .prepare(
            "SELECT id, raw_path FROM messages
             WHERE (?1 IS NULL OR account_id = ?1) AND raw_path LIKE '%gmail-sent-%'",
        )?
        .query_map([account_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

/// The cached files of message `id`.
fn cached_files(conn: &Connection, id: i64) -> Result<Vec<String>> {
    Ok(conn
        .prepare(
            "SELECT file_path FROM attachments
             WHERE message_id = ?1 AND file_path IS NOT NULL",
        )?
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Make message `id` forget its copy at `path` and the files of that copy,
/// and have its body read from Gmail again. Returns its thread and the cached
/// files to remove. None when the message changed since it was found.
fn forget_copy(
    conn: &mut Connection,
    id: i64,
    path: &str,
) -> Result<Option<(Option<i64>, Vec<String>)>> {
    let tx = conn.transaction()?;
    let refers = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE id = ?1 AND raw_path = ?2)",
        params![id, path],
        |row| row.get::<_, bool>(0),
    )?;
    if !refers || !is_on_gmail(&tx, id)? {
        return Ok(None);
    }
    let mut files = crate::sync::gmail::take_draft_copies(&tx, id)?;
    files.retain(|file| file != path);
    repo::messages::fetch_body_again(&tx, id)?;
    let thread_id = repo::messages::get_row(&tx, id)?.and_then(|row| row.thread_id);
    if let Some(thread_id) = thread_id {
        repo::threads::recompute(&tx, thread_id)?;
    }
    repo::search::index_message(&tx, id)?;
    tx.commit()?;
    Ok(Some((thread_id, files)))
}

/// Remove cached files of an account, with the bytes of the sender that the
/// cache keeps beside text.
async fn remove_cached(paths: &Paths, account_id: i64, files: &[String]) {
    let root = paths.attachments_dir(account_id);
    for file in files {
        let beside = Path::new(file).with_file_name(crate::ORIGINAL_ATTACHMENT);
        crate::remove_staged_attachment(&root, &beside.to_string_lossy()).await;
        crate::remove_staged_attachment(&root, file).await;
    }
}

/// The contents of each file of the message `raw`, as the cache holds them.
fn contents(raw: &[u8]) -> Vec<Vec<u8>> {
    crate::sync::ingest::parse_or_text(raw)
        .attachments
        .iter()
        .filter_map(|file| crate::mime::extract_attachment(raw, &file.part_id).ok())
        .flat_map(|(file, _)| [Some(file.bytes), file.original])
        .flatten()
        .filter(|bytes| !bytes.is_empty())
        .collect()
}

/// The files in `dir`, the attachment cache of an account, that no attachment
/// refers to, with their sizes. `cached` has the place of each other one: the
/// name of its folder and its own. No symbolic link is followed.
fn loose_files(dir: &Path, cached: &HashSet<PathBuf>) -> Result<Vec<(PathBuf, u64)>> {
    let mut loose = Vec::new();
    for folder in entries(dir)? {
        let name = folder.file_name();
        let of_attachment = name
            .to_str()
            .is_some_and(|name| name.bytes().all(|byte| byte.is_ascii_digit()));
        if !of_attachment || !folder.file_type()?.is_dir() {
            continue;
        }
        for file in entries(&folder.path())? {
            if file.file_type()?.is_file()
                && !cached.contains(&Path::new(&name).join(file.file_name()))
            {
                loose.push((file.path(), file.metadata()?.len()));
            }
        }
    }
    Ok(loose)
}

/// What `dir` holds: nothing when there is no such folder.
fn entries(dir: &Path) -> Result<Vec<std::fs::DirEntry>> {
    match std::fs::read_dir(dir) {
        Ok(entries) => Ok(entries.collect::<std::io::Result<_>>()?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// Remove `copies`, which no message refers to, and before each one the files
/// of `loose` with the contents of one of its files. These are from
/// attachments that a later read of the message replaced, or that the app
/// stopped before it could remove.
fn remove_copies(copies: Vec<PathBuf>, mut loose: Vec<(PathBuf, u64)>) -> Result<()> {
    for copy in copies {
        for bytes in contents(&std::fs::read(&copy)?) {
            let mut kept = Vec::new();
            for (path, size) in loose {
                if size == bytes.len() as u64 && std::fs::read(&path)? == bytes {
                    std::fs::remove_file(&path)?;
                    // Only an empty folder goes.
                    if let Some(folder) = path.parent() {
                        let _ = std::fs::remove_dir(folder);
                    }
                } else {
                    kept.push((path, size));
                }
            }
            loose = kept;
        }
        std::fs::remove_file(&copy)?;
    }
    Ok(())
}

impl Core {
    /// Remove the copies some time after the app starts. After a failure, the
    /// next start continues.
    pub(crate) async fn gmail_sent_copies_task(&self) {
        tokio::time::sleep(FIRST_AFTER).await;
        if let Err(error) = self.remove_gmail_sent_copies().await {
            tracing::warn!(%error, "removing old copies of sent Gmail messages failed");
        }
    }

    /// Remove the old plaintext copies of protected Gmail messages, unless the
    /// profile has none left. A copy that a message refers to and that can be
    /// the only readable form of that message stays for a later start. A copy
    /// that no message refers to has no key check.
    pub async fn remove_gmail_sent_copies(&self) -> Result<()> {
        self.remove_gmail_sent_copies_with(&Gpg::default()).await
    }

    async fn remove_gmail_sent_copies_with(&self, gpg: &Gpg) -> Result<()> {
        let accounts = self
            .db
            .read(|conn| {
                let done = conn
                    .query_row("SELECT 1 FROM app_settings WHERE key = ?1", [DONE], |_| {
                        Ok(())
                    })
                    .optional()?
                    .is_some();
                if done {
                    return Ok(None);
                }
                let accounts = conn
                    .prepare("SELECT id FROM accounts WHERE mail_protocol = 'gmail'")?
                    .query_map([], |row| row.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(Some(accounts))
            })
            .await?;
        let Some(accounts) = accounts else {
            return Ok(());
        };
        let mut all = true;
        for &account_id in &accounts {
            all &= self.forget_sent_copies(gpg, account_id).await?;
        }
        for &account_id in &accounts {
            all &= self.remove_unused_sent_copies(account_id).await?;
        }
        if all {
            self.db
                .write(|conn| {
                    conn.execute(
                        "INSERT OR IGNORE INTO app_settings (key, value) VALUES (?1, '1')",
                        [DONE],
                    )?;
                    Ok(())
                })
                .await?;
        }
        Ok(())
    }

    /// Make each message of the account forget its copy. Returns whether none
    /// had to keep it.
    async fn forget_sent_copies(&self, gpg: &Gpg, account_id: i64) -> Result<bool> {
        let dir = self.paths.mail_dir(account_id);
        let found = self
            .db
            .read(move |conn| references(conn, Some(account_id)))
            .await?;
        let mut all = true;
        let mut thread_ids = Vec::new();
        for (id, path) in found {
            if !is_copy_in(&dir, Path::new(&path)).await {
                continue;
            }
            let sent = self
                .db
                .read(move |conn| {
                    if !is_on_gmail(conn, id)? {
                        return Ok(None);
                    }
                    let key = sender_key(conn, account_id, id)?;
                    Ok(Some((key, sent_at(conn, id)?, cached_files(conn, id)?)))
                })
                .await?;
            let Some((key, sent_at, files)) = sent else {
                all = false;
                continue;
            };
            if let Some(key) = key
                && !gpg.can_decrypt(&key, sent_at).await
            {
                tracing::info!(
                    id,
                    "no secret key here opens a sent message; its copy stays"
                );
                all = false;
                continue;
            }
            // Before the rows go, as only they name these files. If the rows
            // stay, the next open takes the files from the copy again.
            remove_cached(&self.paths, account_id, &files).await;
            let forgotten = self
                .db
                .write(move |conn| forget_copy(conn, id, &path))
                .await?;
            let Some((thread_id, files)) = forgotten else {
                all = false;
                continue;
            };
            // An open meanwhile can have cached them again.
            remove_cached(&self.paths, account_id, &files).await;
            thread_ids.extend(thread_id);
        }
        if !thread_ids.is_empty() {
            self.bus.emit(CoreEvent::MailUpdated { thread_ids });
        }
        Ok(all)
    }

    /// Remove the copies in the mail folder of the account that no message
    /// refers to. Returns whether none had to stay.
    async fn remove_unused_sent_copies(&self, account_id: i64) -> Result<bool> {
        let dir = self.paths.mail_dir(account_id);
        let copies = blocking(move || {
            let mut copies = Vec::new();
            for entry in entries(&dir)? {
                if let Some(id) = copy_id(&entry.file_name())
                    && entry.file_type()?.is_file()
                {
                    copies.push((id, entry.path()));
                }
            }
            Ok(copies)
        })
        .await?;
        if copies.is_empty() {
            return Ok(true);
        }
        let found = copies.len();
        let (unused, cached) = self
            .db
            .read(move |conn| {
                let used: HashSet<i64> = references(conn, None)?
                    .iter()
                    .filter_map(|(_, path)| copy_id(Path::new(path).file_name()?))
                    .collect();
                let mut unused = Vec::new();
                for (id, path) in copies {
                    // The old send wrote the copy before it recorded that the
                    // message went out.
                    let waits = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM messages WHERE id = ?1 AND account_id = ?2)",
                        [id, account_id],
                        |row| row.get::<_, bool>(0),
                    )? && !is_on_gmail(conn, id)?;
                    if !used.contains(&id) && !waits {
                        unused.push(path);
                    }
                }
                let files = conn
                    .prepare(
                        "SELECT a.file_path FROM attachments a
                         JOIN messages m ON m.id = a.message_id
                         WHERE m.account_id = ?1 AND a.file_path IS NOT NULL",
                    )?
                    .query_map([account_id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let mut cached = HashSet::new();
                for file in &files {
                    let file = Path::new(file);
                    if let (Some(folder), Some(name)) =
                        (file.parent().and_then(Path::file_name), file.file_name())
                    {
                        cached.insert(Path::new(folder).join(name));
                        cached.insert(Path::new(folder).join(crate::ORIGINAL_ATTACHMENT));
                    }
                }
                Ok((unused, cached))
            })
            .await?;
        let all = unused.len() == found;
        let attachments = self.paths.attachments_dir(account_id);
        let removed = unused.len();
        blocking(move || remove_copies(unused, loose_files(&attachments, &cached)?)).await?;
        if removed > 0 {
            tracing::info!(account_id, removed, "removed old copies of sent messages");
        }
        Ok(all)
    }
}

/// Run `work`, which reads and removes files, off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Other(error.to_string()))?
}

#[cfg(test)]
#[path = "gmail_sent_copies_tests.rs"]
mod tests;
