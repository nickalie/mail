use super::*;
use crate::db::testutil;
use serde_json::json;

/// The MIME that the old send kept: a text and two files.
const COPY: &str = "From: me@gmail.example\r\nTo: buyer@shop.example\r\nSubject: Plan\r\n\
    MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
    --b\r\nContent-Type: text/plain\r\n\r\nThe secret plan.\r\n\
    --b\r\nContent-Type: application/pdf\r\n\
    Content-Disposition: attachment; filename=\"plan.pdf\"\r\n\r\n%PDF secret\r\n\
    --b\r\nContent-Type: text/plain; charset=iso-8859-1\r\n\
    Content-Transfer-Encoding: quoted-printable\r\n\
    Content-Disposition: attachment; filename=\"notes.txt\"\r\n\r\nSecret caf=E9\r\n--b--\r\n";

/// Gmail accounts 1 and 3, and IMAP account 2.
async fn start() -> (tempfile::TempDir, Core) {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::start_mail_ui(Paths::for_tests(dir.path()))
        .await
        .unwrap();
    core.db
        .write(|conn| {
            testutil::seed_account(conn);
            conn.execute_batch(
                "INSERT INTO accounts (id, email, provider, auth_kind, username, incoming_host,
                     incoming_port, smtp_host, smtp_port, created_at, mail_protocol, settings_json)
                   SELECT n, n || '@shop.example', provider, auth_kind, username, incoming_host,
                     incoming_port, smtp_host, smtp_port, created_at, mail_protocol, settings_json
                   FROM accounts, (SELECT 2 AS n UNION SELECT 3);
                 UPDATE accounts SET provider = 'gmail', mail_protocol = 'gmail' WHERE id <> 2;
                 INSERT INTO folders (id, account_id, path) VALUES (2, 2, 'Sent'), (3, 3, 'Sent');",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    for account in 1..=3 {
        std::fs::create_dir_all(core.paths.mail_dir(account)).unwrap();
    }
    (dir, core)
}

/// Write file `name` into the mail folder of `account`.
fn mail_file(core: &Core, account: i64, name: &str) -> PathBuf {
    let path = core.paths.mail_dir(account).join(name);
    std::fs::write(&path, COPY).unwrap();
    path
}

/// Write `bytes` as a file that the app cached of attachment `id`.
fn cached_file(core: &Core, account: i64, id: i64, name: &str, bytes: &[u8]) -> PathBuf {
    let dir = core.paths.attachments_dir(account).join(id.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
    dir.join(name)
}

/// The security of a send that encrypts, or else only signs.
fn security(encrypts: bool) -> serde_json::Value {
    json!({"signingFingerprint": "A".repeat(40), "signByDefault": true,
           "requireEncryption": encrypts, "recipientKeys": {}})
}

/// Message `id` of `account` as the old send stored it, with its copy at
/// `path` and its file plan.pdf as attachment `id`, which the user opened.
async fn sent(core: &Core, account: i64, id: i64, path: &Path, encrypts: bool) -> PathBuf {
    let file = cached_file(core, account, id, "plan.pdf", b"%PDF secret");
    let (path, cached) = (path.to_str().unwrap().to_owned(), file.clone());
    core.db
        .write(move |conn| {
            conn.execute(
                "INSERT INTO threads (id, account_id, subject_norm) VALUES (?1, ?2, 'plan')",
                [id, account],
            )?;
            conn.execute(
                "INSERT INTO messages (id, account_id, thread_id, folder_id, gm_msgid, subject,
                     date, is_outgoing, has_attachments, body_state, raw_path)
                 VALUES (?1, ?2, ?1, ?2, 'gmail-' || ?1, 'Plan', 1, 1, 1, 'cached', ?3)",
                params![id, account, path],
            )?;
            conn.execute(
                "INSERT INTO message_bodies (message_id, text_body) VALUES (?1, 'The plan.')",
                [id],
            )?;
            conn.execute(
                "INSERT INTO attachments (id, message_id, part_id, filename, size, file_path)
                 VALUES (?1, ?1, '0', 'plan.pdf', 11, ?2)",
                params![id, cached.to_str()],
            )?;
            conn.execute(
                "INSERT INTO attachment_text_fts (rowid, content) VALUES (?1, 'secret')",
                [id],
            )?;
            let payload = json!({"draftId": id, "mailSecurity": security(encrypts)});
            let send =
                repo::actions::enqueue(conn, account, "send", Some(id), None, &payload, None)?;
            repo::actions::set_state(conn, send, "done", None)
        })
        .await
        .unwrap();
    file
}

/// Of message `id`: its body state, its `raw_path`, and how many files it
/// has, also in the search index.
async fn stored(core: &Core, id: i64) -> (String, Option<String>, i64, i64) {
    core.db
        .read(move |conn| {
            Ok(conn.query_row(
                "SELECT body_state, raw_path,
                        (SELECT COUNT(*) FROM attachments WHERE message_id = m.id),
                        (SELECT COUNT(*) FROM attachment_text_fts WHERE rowid = m.id)
                 FROM messages m WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?)
        })
        .await
        .unwrap()
}

/// What [`stored`] gives for a message with its copy, and for one whose body
/// comes from Gmail again.
fn kept(path: &Path) -> (String, Option<String>, i64, i64) {
    let path = path.to_str().unwrap().to_owned();
    ("cached".into(), Some(path), 1, 1)
}
fn forgotten() -> (String, Option<String>, i64, i64) {
    ("none".into(), None, 0, 0)
}

async fn run_sql(core: &Core, sql: &'static str) {
    core.db
        .write(move |conn| Ok(conn.execute_batch(sql)?))
        .await
        .unwrap();
}

/// Remove the copies, with a keyring that has no key.
async fn remove(core: &Core) {
    let home = tempfile::tempdir().unwrap();
    core.remove_gmail_sent_copies_with(&Gpg::at(home.path().into()))
        .await
        .unwrap();
}

#[test]
fn only_the_exact_name_is_a_copy() {
    assert_eq!(copy_id(OsStr::new("gmail-sent-12.eml")), Some(12));
    for name in [
        "gmail-sent-.eml",
        "gmail-sent-0.eml",
        "gmail-sent-012.eml",
        "gmail-sent-+12.eml",
        "gmail-sent--12.eml",
        "gmail-sent-12.eml.bak",
        "gmail-sent-12a.eml",
        ".gmail-sent-12.eml",
        "gmail-12.eml",
        "12.eml",
    ] {
        assert_eq!(copy_id(OsStr::new(name)), None, "{name}");
    }
}

#[tokio::test]
async fn copies_and_their_cached_files_go_once_and_other_files_stay() {
    let (dir, core) = start().await;
    let copy = mail_file(&core, 1, "gmail-sent-10.eml");
    let cached = sent(&core, 1, 10, &copy, false).await;
    // The copy of this message is gone already.
    let gone = core.paths.mail_dir(1).join("gmail-sent-11.eml");
    sent(&core, 1, 11, &gone, false).await;
    let unused = mail_file(&core, 1, "gmail-sent-99.eml");
    // A later read of a message replaced the attachments of these.
    let replaced = [
        cached_file(&core, 1, 40, "encrypted.asc", b"%PDF secret"),
        cached_file(&core, 1, 41, "notes.txt", "Secret café".as_bytes()),
        cached_file(&core, 1, 41, ".original", b"Secret caf\xe9"),
    ];

    let mut others = vec![
        mail_file(&core, 1, "gmail-18f0.eml"),
        mail_file(&core, 1, "gmail-sent-098.eml"),
        mail_file(&core, 1, "gmail-sent-98.eml.bak"),
        mail_file(&core, 1, "7.eml"),
        // Account 2 is not a Gmail account.
        mail_file(&core, 2, "gmail-sent-97.eml"),
        cached_file(&core, 1, 42, "other.pdf", b"%PDF public"),
        cached_file(&core, 3, 43, "plan.pdf", b"%PDF secret"),
    ];
    let foreign = mail_file(&core, 2, "gmail-sent-20.eml");
    others.push(sent(&core, 2, 20, &foreign, false).await);
    // The file of another message has the same contents.
    let original = mail_file(&core, 1, "gmail-18f1.eml");
    others.push(sent(&core, 1, 12, &original, false).await);
    let folder = core.paths.mail_dir(1).join("gmail-sent-96.eml");
    std::fs::create_dir(&folder).unwrap();
    others.push(folder);
    #[cfg(unix)]
    {
        let target = dir.path().join("outside.eml");
        std::fs::write(&target, COPY).unwrap();
        let link = core.paths.mail_dir(1).join("gmail-sent-95.eml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        others.extend([target, link]);
    }

    let mut events = core.bus.subscribe();
    remove(&core).await;
    assert_eq!(stored(&core, 10).await, forgotten());
    assert_eq!(stored(&core, 11).await, forgotten());
    for path in [&copy, &cached, &unused].into_iter().chain(&replaced) {
        assert!(!path.exists(), "{}", path.display());
    }
    let others_stay = || {
        for path in &others {
            assert!(path.symlink_metadata().is_ok(), "{}", path.display());
        }
    };
    others_stay();
    assert_eq!(stored(&core, 20).await, kept(&foreign));
    assert_eq!(stored(&core, 12).await, kept(&original));
    let mut told = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let CoreEvent::MailUpdated { thread_ids } = event {
            told.extend(thread_ids);
        }
    }
    assert_eq!(told, [10, 11]);

    // The profile is done: a later run does nothing.
    let late = mail_file(&core, 1, "gmail-sent-94.eml");
    remove(&core).await;
    assert!(late.exists());
    others_stay();
    drop(dir);
}

#[tokio::test]
async fn a_copy_in_the_folder_of_another_account_stays() {
    let (_dir, core) = start().await;
    let copy = mail_file(&core, 3, "gmail-sent-30.eml");
    let cached = sent(&core, 1, 30, &copy, false).await;
    remove(&core).await;
    assert_eq!(stored(&core, 30).await, kept(&copy));
    assert!(copy.exists() && cached.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_message_whose_copy_is_a_symbolic_link_keeps_it() {
    let (dir, core) = start().await;
    let target = dir.path().join("outside.eml");
    std::fs::write(&target, COPY).unwrap();
    let link = core.paths.mail_dir(1).join("gmail-sent-10.eml");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let cached = sent(&core, 1, 10, &link, false).await;
    remove(&core).await;
    assert_eq!(stored(&core, 10).await, kept(&link));
    assert!(link.is_symlink() && target.exists() && cached.exists());
}

#[tokio::test]
async fn a_copy_stays_until_gmail_has_the_message() {
    let (_dir, core) = start().await;
    let mut copies = Vec::new();
    for id in [10, 11, 12] {
        let copy = mail_file(&core, 1, &format!("gmail-sent-{id}.eml"));
        sent(&core, 1, id, &copy, false).await;
        copies.push(copy);
    }
    // One has no Gmail id, the send of one waits, and the app stopped before
    // the send of one was stored.
    run_sql(
        &core,
        "UPDATE messages SET gm_msgid = NULL WHERE id = 10;
         UPDATE pending_actions SET state = 'pending' WHERE message_id = 11;
         UPDATE messages SET is_draft = 1, raw_path = NULL WHERE id = 12;",
    )
    .await;
    remove(&core).await;
    assert_eq!(stored(&core, 10).await, kept(&copies[0]));
    assert_eq!(stored(&core, 11).await, kept(&copies[1]));
    assert!(copies.iter().all(|copy| copy.exists()));

    run_sql(
        &core,
        "UPDATE messages SET gm_msgid = 'sent-' || id, is_draft = 0;
         UPDATE pending_actions SET state = 'done';",
    )
    .await;
    remove(&core).await;
    assert_eq!(stored(&core, 10).await, forgotten());
    assert_eq!(stored(&core, 11).await, forgotten());
    assert!(copies.iter().all(|copy| !copy.exists()));
}

#[tokio::test]
async fn a_stop_after_the_transaction_is_repaired_at_the_next_run() {
    let (_dir, core) = start().await;
    let copy = mail_file(&core, 1, "gmail-sent-10.eml");
    let cached = sent(&core, 1, 10, &copy, false).await;
    let path = copy.to_str().unwrap().to_owned();
    let forgot = core
        .db
        .write(move |conn| forget_copy(conn, 10, &path))
        .await
        .unwrap();
    assert!(forgot.is_some());
    assert!(copy.exists() && cached.exists());
    remove(&core).await;
    assert!(!copy.exists());
    assert!(!cached.exists());
}

#[tokio::test]
async fn an_encrypted_message_keeps_its_copy_without_the_secret_key() {
    let (_dir, core) = start().await;
    let encrypted = mail_file(&core, 1, "gmail-sent-10.eml");
    let cached = sent(&core, 1, 10, &encrypted, true).await;
    // The app forgot the send of this one, so nothing tells that it was only
    // signed, and the account has no key now.
    let unknown = mail_file(&core, 1, "gmail-sent-11.eml");
    sent(&core, 1, 11, &unknown, false).await;
    run_sql(&core, "DELETE FROM pending_actions WHERE message_id = 11").await;
    let signed = mail_file(&core, 1, "gmail-sent-12.eml");
    sent(&core, 1, 12, &signed, false).await;
    for _ in 0..2 {
        remove(&core).await;
        assert_eq!(stored(&core, 10).await, kept(&encrypted));
        assert_eq!(stored(&core, 11).await, kept(&unknown));
        assert_eq!(stored(&core, 12).await, forgotten());
        assert!(encrypted.exists() && cached.exists() && unknown.exists());
        assert!(!signed.exists());
    }
}

/// The keys that [`sender_key`] gives for messages 10 and 11 of account 1,
/// after the account gets key `key`.
async fn sender_keys(core: &Core, key: String) -> (Option<String>, Option<String>) {
    core.db
        .write(move |conn| {
            let mut account = repo::accounts::get_config(conn, 1)?.unwrap();
            account.settings.security.signing_fingerprint = key;
            repo::accounts::set_settings(conn, 1, &account.settings)?;
            Ok((sender_key(conn, 1, 10)?, sender_key(conn, 1, 11)?))
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn the_key_check_uses_the_earliest_date_after_gmail_gave_one() {
    let (_dir, core) = start().await;
    let copy = mail_file(&core, 1, "gmail-sent-10.eml");
    sent(&core, 1, 10, &copy, true).await;
    for (dates, seconds) in [("9000, NULL", 0), ("9000, 5000", 5), ("4000, 5000", 4)] {
        let found = core.db.write(move |conn| {
            conn.execute_batch(&format!(
                "UPDATE messages SET (date, internal_date) = ({dates}) WHERE id = 10"
            ))?;
            sent_at(conn, 10)
        });
        assert_eq!(found.await.unwrap(), seconds, "{dates}");
    }
}

#[tokio::test]
async fn the_key_check_uses_the_key_of_the_send_before_the_key_of_the_account() {
    let (_dir, core) = start().await;
    let (sent_key, account_key) = ("A".repeat(40), "B".repeat(40));
    for (id, encrypts) in [(10, true), (11, false)] {
        let copy = mail_file(&core, 1, &format!("gmail-sent-{id}.eml"));
        sent(&core, 1, id, &copy, encrypts).await;
    }
    // The account changed its key after the sends. Message 11 was only signed.
    assert_eq!(
        sender_keys(&core, account_key.clone()).await,
        (Some(sent_key), None)
    );
    // The app forgot the sends: the key of the account is all that is left.
    run_sql(&core, "DELETE FROM pending_actions").await;
    let account_key = Some(account_key);
    assert_eq!(
        sender_keys(&core, account_key.clone().unwrap()).await,
        (account_key.clone(), account_key)
    );
}
