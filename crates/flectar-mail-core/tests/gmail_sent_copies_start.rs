//! A profile of an earlier version of the app has plaintext copies of signed
//! and encrypted messages that it sent from Gmail with files. The app starts,
//! and some time after the start it removes the copies itself. The user then
//! opens each message in Sent as Gmail has it.
//!
//! Each start of the app is a runtime of its own, so that a stop of the app
//! stops all of its tasks. Two Gmail accounts use local Gmail servers, and an
//! IMAP account has a draft. The keys are in a real GnuPG keyring:
//!
//! - a key whose encryption subkey expired after the send: the copy goes;
//! - a key with a new subkey and no secret part of the old one: the copy stays;
//! - a key with no secret part: the copy stays.
//!
//! When the user imports the secret parts again, the next start removes these
//! copies too, also while Gmail does not answer. Then a start does nothing.
//!
//! Skipped without GnuPG. This file keeps to one test, as `support/gmail.rs`
//! explains, and it points GnuPG at a test keyring through the process
//! environment.
#![cfg(all(desktop, unix, not(target_vendor = "apple")))]

use base64::{Engine, engine::general_purpose::STANDARD};
use flectar_mail_core::Core;
use flectar_mail_core::accounts::credentials::{
    CredentialStore, DevelopmentFileCredentialStore, Slot,
};
use flectar_mail_core::config::Paths;
use flectar_mail_core::mail_security::MailSecurity;
use flectar_mail_core::models::{
    Address, DownloadPolicy, DraftAttachmentIn, MessageDetail, QueueSendArgs, SaveDraftArgs, View,
};
use flectar_mail_core::net::proxy;
use gmail_support::{Gmail, start_core, start_gmail, subjects, sync, trust_server};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "support/gmail.rs"]
mod gmail_support;

/// The key in `app_settings` that the app writes when no copy is left.
const DONE: &str = "gmail-sent-copies-removed";
/// The Gmail accounts. Account 2 is the IMAP account of `start_core`.
const GMAIL: [i64; 2] = [1, 3];

/// A test keyring. Its GnuPG daemons stop when it goes.
struct Keyring(tempfile::TempDir);

impl Keyring {
    fn gpg(&self, args: &[&str]) -> String {
        let output = Command::new("gpg")
            .args(["--batch", "--yes", "--pinentry-mode", "loopback"])
            .args(["--passphrase", ""])
            .arg("--homedir")
            .arg(self.0.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The fingerprints of the key `key` and of its subkeys, in that order.
    fn fingerprints(&self, key: &str) -> Vec<String> {
        self.gpg(&["--with-colons", "--list-secret-keys", key])
            .lines()
            .filter_map(|line| line.strip_prefix("fpr:"))
            .filter_map(|rest| rest.split(':').find(|field| field.len() == 40))
            .map(str::to_owned)
            .collect()
    }

    /// A new key for `user` that signs, with a subkey that encrypts. Returns
    /// the fingerprints of the key and of the subkey.
    fn key(&self, user: &str) -> (String, String) {
        self.gpg(&["--quick-gen-key", user, "default", "default", "1d"]);
        let all = self.fingerprints(&format!("={user}"));
        (all[0].clone(), all[1].clone())
    }

    /// Import `armored` keys.
    fn import(&self, armored: &str) {
        let file = self.0.path().join("import.asc");
        std::fs::write(&file, armored).unwrap();
        self.gpg(&["--import", file.to_str().unwrap()]);
        std::fs::remove_file(file).unwrap();
    }

    /// The listing of the secret key `key`.
    fn secret_listing(&self, key: &str) -> String {
        self.gpg(&["--with-colons", "--list-secret-keys", key])
    }
}

impl Drop for Keyring {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(self.0.path())
            .args(["--kill", "all"])
            .output();
    }
}

/// A message that the user sends with one file, and that the earlier version
/// kept a plaintext copy of.
struct Sent {
    account: i64,
    subject: &'static str,
    text: &'static str,
    file: &'static str,
    bytes: Vec<u8>,
}

impl Sent {
    fn new(account: i64, subject: &'static str, text: &'static str, file: &'static str) -> Self {
        Self {
            account,
            subject,
            text,
            file,
            bytes: format!("%PDF-1.7 {subject} {text}").repeat(3).into_bytes(),
        }
    }

    fn encoded(&self) -> String {
        STANDARD.encode(&self.bytes)
    }

    /// What no file on the disk may hold after its copy goes.
    fn secrets(&self) -> Vec<Vec<u8>> {
        let encoded = self.encoded();
        vec![
            self.bytes.clone(),
            encoded.as_bytes()[..60].to_vec(),
            self.text.as_bytes().to_vec(),
        ]
    }

    /// The MIME that the send had before mail security, as the earlier
    /// version kept it.
    fn plaintext(&self) -> String {
        format!(
            "From: me@gmail.example\r\nTo: buyer@shop.example\r\nSubject: {}\r\n\
             MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
             --b\r\nContent-Type: text/plain\r\n\r\n{}\r\n\
             --b\r\nContent-Type: application/pdf; name=\"{}\"\r\n\
             Content-Disposition: attachment; filename=\"{}\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{}\r\n--b--\r\n",
            self.subject,
            self.text,
            self.file,
            self.file,
            self.encoded()
        )
    }
}

/// A proxy setting that sends the account to the server on `port`.
fn through(port: u16) -> proxy::AccountOverride {
    let server = proxy::ManualProxy {
        kind: proxy::ProxyKind::Http,
        host: "127.0.0.1".into(),
        port,
        user: String::new(),
        bypass: String::new(),
    };
    proxy::AccountOverride::Own(proxy::Manual::new(&server, None))
}

/// A port where nothing answers: Gmail cannot be reached. A connection to
/// the port holds it while the second value lives, so that no server of
/// another test can listen on it.
fn closed_port() -> (u16, impl Sized) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let client = std::net::TcpStream::connect(address).unwrap();
    let (server, _) = listener.accept().unwrap();
    (address.port(), (client, server))
}

/// Start the app again on the profile in `dir`, with each Gmail account on
/// the server of its port.
async fn restart(dir: &Path, ports: [u16; 2]) -> Core {
    let credentials = DevelopmentFileCredentialStore::new(dir.join("credentials.json"));
    let core = Core::start_mail_ui_with_credentials(Paths::for_tests(dir), Arc::new(credentials))
        .await
        .unwrap();
    // The start reads the proxy of each account from the profile.
    for (account, port) in GMAIL.into_iter().zip(ports) {
        proxy::set_account(account, Some(through(port)));
    }
    core.start_accounts_now().await;
    core
}

/// A new draft from `account` to `buyer@shop.example` with `file`.
fn draft(account: i64, subject: &str, text: &str, file: &Path) -> SaveDraftArgs {
    SaveDraftArgs {
        draft_id: None,
        account_id: account,
        from: None,
        to: vec![Address {
            name: None,
            email: "buyer@shop.example".into(),
        }],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: subject.into(),
        body_text: text.into(),
        body_html: None,
        mode: "new".into(),
        in_reply_to_message_id: None,
        in_reply_to_header: None,
        attachments: vec![DraftAttachmentIn {
            file_path: file.to_str().unwrap().into(),
            filename: file.file_name().unwrap().to_str().unwrap().into(),
            mime_type: None,
        }],
        request_read_receipt: false,
        importance: Default::default(),
    }
}

/// The user writes `sent` with its file in `files` and sends it.
async fn send(core: &Core, files: &Path, sent: &Sent) {
    let file = files.join(sent.file);
    std::fs::write(&file, &sent.bytes).unwrap();
    let args = draft(sent.account, sent.subject, sent.text, &file);
    let draft = core.save_draft(args).await.unwrap();
    if sent.account == 1 {
        sync(core).await;
    } else {
        core.sync_accounts(Some(&[sent.account])).await.unwrap();
    }
    let args = QueueSendArgs {
        draft_id: draft,
        send_at: None,
        remind_at: None,
    };
    let queued = core.queue_send(args).await.unwrap();
    assert!(core.send_now(queued.action_id).await.unwrap());
    core.wait_for_send(queued.action_id).await.unwrap();
}

/// The thread of `subject` in Sent.
async fn sent_thread(core: &Core, subject: &str) -> i64 {
    let page = core.list_threads(View::Sent, None, None, None, None, (None, 20));
    let threads = page.await.unwrap().threads;
    let thread = threads.iter().find(|thread| thread.subject == subject);
    thread
        .unwrap_or_else(|| panic!("{subject} is not in Sent"))
        .id
}

/// The user opens the thread of `subject` until its sent message is read,
/// for `limit` at most. Returns that message.
async fn open(core: &Core, subject: &str, limit: Duration) -> MessageDetail {
    let thread = sent_thread(core, subject).await;
    let started = Instant::now();
    loop {
        let messages = core.get_thread(thread).await.unwrap().messages;
        let sent = messages.into_iter().find(|message| message.is_outgoing);
        let sent = sent.unwrap_or_else(|| panic!("{subject} has no sent message"));
        if sent.body_state == "cached" {
            return sent;
        }
        assert!(started.elapsed() < limit, "{sent:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The names of the files that the message shows.
fn names(message: &MessageDetail) -> Vec<&str> {
    let files = message.attachments.iter().filter(|file| !file.in_body);
    files.filter_map(|file| file.filename.as_deref()).collect()
}

/// `message` shows as its encrypted form alone, and opens through OpenPGP
/// with the text and the file of `sent`.
async fn opens_decrypted(core: &Core, message: &MessageDetail, sent: &Sent) {
    assert_eq!(names(message), ["encrypted.asc"], "{}", sent.subject);
    assert_eq!(message.text_body, None, "{}", sent.subject);
    let opened = core.open_openpgp_message(message.id).await.unwrap();
    assert!(opened.text.contains(sent.text), "{}", opened.text);
    assert!(opened.status.contains("Decrypted"), "{}", opened.status);
    let mime = String::from_utf8(opened.mime).unwrap().replace("\r\n", "");
    assert!(mime.contains(&sent.encoded()), "{}", sent.subject);
}

/// `message` shows the plaintext of `sent`, as the copy holds it.
async fn opens_plaintext(core: &Core, message: &MessageDetail, sent: &Sent) {
    let text = message.text_body.as_deref().unwrap_or_default();
    assert!(text.contains(sent.text), "{}: {text}", sent.subject);
    assert_eq!(names(message), [sent.file], "{}", sent.subject);
    let file = core
        .get_attachment(message.attachments[0].id)
        .await
        .unwrap();
    assert_eq!(std::fs::read(file).unwrap(), sent.bytes, "{}", sent.subject);
}

/// The files under `dir` that hold one of `secrets`, but for the databases.
fn holding(dir: &Path, secrets: &[Vec<u8>]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(holding(&path, secrets));
        } else if !path.to_str().unwrap().contains(".db") {
            let bytes = std::fs::read(&path).unwrap();
            let holds = |secret: &Vec<u8>| bytes.windows(secret.len()).any(|part| part == secret);
            if secrets.iter().any(holds) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Whether the profile is marked as one with no copy left.
async fn done(core: &Core) -> bool {
    core.db
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM app_settings WHERE key = ?1)",
                [DONE],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap()
}

/// Store `sent` as the earlier version of the app did: with a copy of its
/// plaintext, whose file the user opened. Returns the paths of the copy and
/// of the opened file.
async fn store_old_copy(core: &Core, dir: &Path, sent: &Sent) -> [PathBuf; 2] {
    let folder = Paths::for_tests(dir).mail_dir(sent.account);
    std::fs::create_dir_all(&folder).unwrap();
    let (subject, account, text, name) = (sent.subject, sent.account, sent.text, sent.file);
    let (copy, file) = core
        .db
        .write(move |conn| {
            let id: i64 = conn.query_row(
                "SELECT id FROM messages
                 WHERE subject = ?1 AND account_id = ?2 AND is_outgoing = 1",
                (subject, account),
                |row| row.get(0),
            )?;
            let copy = folder.join(format!("gmail-sent-{id}.eml"));
            conn.execute("DELETE FROM attachments WHERE message_id = ?1", [id])?;
            conn.execute(
                "INSERT INTO attachments (message_id, part_id, filename, mime_type, size)
                 VALUES (?1, '0', ?2, 'application/pdf', 1)",
                (id, name),
            )?;
            let file = conn.last_insert_rowid();
            conn.execute(
                "UPDATE message_bodies SET text_body = ?2 WHERE message_id = ?1",
                (id, text),
            )?;
            conn.execute(
                "UPDATE messages SET raw_path = ?2, body_state = 'cached' WHERE id = ?1",
                (id, copy.to_str().unwrap()),
            )?;
            // The earlier version did not know the mark.
            conn.execute("DELETE FROM app_settings WHERE key = ?1", [DONE])?;
            Ok((copy, file))
        })
        .await
        .unwrap();
    std::fs::write(&copy, sent.plaintext()).unwrap();
    let opened = core.get_attachment(file).await.unwrap();
    [copy, opened.into()]
}

/// Wait until none of `paths` is on the disk, for `limit` at most. Returns the
/// time that it took.
async fn until_gone(paths: &[PathBuf], limit: Duration) -> Duration {
    let started = Instant::now();
    while paths.iter().any(|path| path.exists()) {
        assert!(started.elapsed() < limit, "still there: {paths:?}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    started.elapsed()
}

#[test]
fn the_start_removes_old_plaintext_copies_of_gmail_messages() {
    if Command::new("gpg").arg("--version").output().is_err() {
        eprintln!("skipped: GnuPG is not installed");
        return;
    }
    let keyring = Keyring(tempfile::tempdir().unwrap());
    {
        use std::os::unix::fs::PermissionsExt;
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(keyring.0.path(), private).unwrap();
    }
    // Each key of the user has a name of its own, so that a search finds it.
    let (mine, _) = keyring.key("Me <me@gmail.example>");
    let (expiring, expiring_sub) = keyring.key("Me Expiring <me@gmail.example>");
    let (rotated, rotated_sub) = keyring.key("Me Rotated <me@gmail.example>");
    let (lost, _) = keyring.key("Me Lost <me@gmail.example>");
    let (yours, _) = keyring.key("You <you@gmail.example>");
    let (buyers, _) = keyring.key("Buyer <buyer@shop.example>");
    trust_server();
    // SAFETY: this binary holds this test alone, and no other thread runs
    // yet: the runtimes start below.
    unsafe { std::env::set_var("GNUPGHOME", keyring.0.path()) };

    let dir = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let gmail = Arc::new(Mutex::new(Gmail::default()));
    let mut you = Gmail::default();
    you.address = Some("you@gmail.example".into());
    let other = Arc::new(Mutex::new(you));
    let plan = Sent::new(1, "plan", "The plan is attached.", "plan.pdf");
    let expired = Sent::new(1, "expired", "The old contract is attached.", "old.pdf");
    let rotation = Sent::new(1, "rotated", "The offer is attached.", "offer.pdf");
    let away = Sent::new(1, "lost", "The invoice is attached.", "invoice.pdf");
    let report = Sent::new(3, "report", "The report is attached.", "report.pdf");
    let hello = Sent::new(1, "hello", "Hello, the menu is attached.", "menu.pdf");
    let local = Sent::new(2, "local", "The local draft has a file.", "local.pdf");
    let security = |key: &str| MailSecurity {
        signing_fingerprint: key.to_owned(),
        sign_by_default: true,
        require_encryption: true,
        recipient_keys: BTreeMap::from([("buyer@shop.example".into(), buyers.clone())]),
    };

    // The first start makes the Gmail account 1 and the IMAP account 2. The
    // user adds the Gmail account 3.
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let core = start_core(dir.path(), start_gmail(gmail.clone()).await).await;
        core.db
            .write(|conn| {
                conn.execute_batch(
                    "INSERT INTO accounts
                       (id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json)
                     VALUES
                       (3,'you@gmail.example','gmail','oauth2','you','127.0.0.1',1,'127.0.0.1',1,0,'gmail','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}');",
                )?;
                Ok(())
            })
            .await
            .unwrap();
    });
    let sign_in = r#"{"version": 1, "refresh_token": "refresh", "client_id": "client"}"#;
    DevelopmentFileCredentialStore::new(dir.path().join("credentials.json"))
        .store(3, Slot::OAuthBundle, sign_in)
        .unwrap();

    // The earlier version: the user sends mail, and the app keeps copies.
    let (rotated_secret, lost_secret) = tokio::runtime::Runtime::new().unwrap().block_on(async {
        let started = Instant::now();
        let ports = [
            start_gmail(gmail.clone()).await,
            start_gmail(other.clone()).await,
        ];
        let core = restart(dir.path(), ports).await;
        for account in GMAIL {
            core.set_account_download(account, DownloadPolicy::Headers)
                .await
                .unwrap();
        }
        sync(&core).await;
        core.sync_accounts(Some(&[3])).await.unwrap();

        // Mail with no security, and a draft of the IMAP account.
        send(&core, files.path(), &hello).await;
        let file = files.path().join(local.file);
        std::fs::write(&file, &local.bytes).unwrap();
        core.save_draft(draft(2, local.subject, local.text, &file))
            .await
            .unwrap();

        core.set_mail_security(1, security(&mine)).await.unwrap();
        send(&core, files.path(), &plan).await;
        // The encryption subkey of this key expires after the send.
        core.set_mail_security(1, security(&expiring))
            .await
            .unwrap();
        send(&core, files.path(), &expired).await;
        keyring.gpg(&["--quick-set-expire", &expiring, "seconds=3", &expiring_sub]);
        // This key gets a new subkey, and the user deletes the secret part
        // of the old one.
        core.set_mail_security(1, security(&rotated)).await.unwrap();
        send(&core, files.path(), &rotation).await;
        let old_sub = format!("{rotated_sub}!");
        let rotated_secret = keyring.gpg(&["--armor", "--export-secret-subkeys", &old_sub]);
        keyring.gpg(&["--quick-add-key", &rotated, "default", "encr", "1d"]);
        keyring.gpg(&["--delete-secret-keys", &old_sub]);
        // The secret part of this key goes from the computer.
        core.set_mail_security(1, security(&lost)).await.unwrap();
        send(&core, files.path(), &away).await;
        let lost_secret = keyring.gpg(&["--armor", "--export-secret-keys", &lost]);
        keyring.gpg(&["--delete-secret-keys", &lost]);
        // The other Gmail account.
        core.set_mail_security(3, security(&yours)).await.unwrap();
        send(&core, files.path(), &report).await;

        let mut sent = subjects(&core, View::Sent).await;
        sent.retain(|subject| subject != "local");
        assert_eq!(
            sent,
            ["expired", "hello", "lost", "plan", "report", "rotated"]
        );

        // This start removes no copy, as there is none yet. Its removal runs
        // one time, so the copies come only after it.
        let limit = Duration::from_secs(90);
        while !done(&core).await {
            assert!(started.elapsed() < limit, "the first removal did not run");
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        for sent in [&plan, &expired, &rotation, &away, &report] {
            store_old_copy(&core, dir.path(), sent).await;
        }
        assert!(!done(&core).await);
        (rotated_secret, lost_secret)
    });

    // The subkeys are as the cases need them.
    let listing = keyring.secret_listing(&expiring);
    assert!(listing.contains("ssb:e:"), "{listing}");
    assert_eq!(keyring.fingerprints(&rotated).len(), 3);
    let listing = keyring.secret_listing(&rotated);
    assert!(listing.contains(":#:"), "{listing}");
    assert!(
        Command::new("gpg")
            .args(["--batch", "--homedir"])
            .arg(keyring.0.path())
            .args(["--list-secret-keys", &lost])
            .output()
            .unwrap()
            .stdout
            .is_empty()
    );

    let folder = |account: i64| Paths::for_tests(dir.path()).mail_dir(account);
    let copy_of = |sent: &Sent| {
        let found = std::fs::read_dir(folder(sent.account))
            .unwrap()
            .find_map(|entry| {
                let path = entry.unwrap().path();
                let holds = std::fs::read_to_string(&path)
                    .is_ok_and(|text| text.contains(&format!("Subject: {}\r\n", sent.subject)));
                holds.then_some(path)
            });
        found.unwrap_or_else(|| panic!("no copy of {}", sent.subject))
    };
    let plain = |sents: &[&Sent]| {
        sents
            .iter()
            .flat_map(|sent| sent.secrets())
            .collect::<Vec<_>>()
    };
    // A file in the folder of the IMAP account with the name of a copy.
    let imap_file = folder(2).join("gmail-sent-1.eml");
    std::fs::create_dir_all(folder(2)).unwrap();
    std::fs::write(&imap_file, rotation.plaintext()).unwrap();
    let gone = [&plan, &expired, &report];
    let gone_copies: Vec<_> = gone.iter().map(|sent| copy_of(sent)).collect();
    let kept_copies = [copy_of(&rotation), copy_of(&away)];
    assert_eq!(holding(dir.path(), &plain(&gone)).len(), 6);

    // The user starts the app. Some time after the start, the copies go
    // that Gmail and the keyring can replace.
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let ports = [
            start_gmail(gmail.clone()).await,
            start_gmail(other.clone()).await,
        ];
        let core = restart(dir.path(), ports).await;
        let started = Instant::now();
        // The start does not wait for the removal.
        tokio::time::sleep(Duration::from_secs(15)).await;
        assert!(gone_copies.iter().all(|path| path.exists()));
        until_gone(&gone_copies, Duration::from_secs(60)).await;
        let took = started.elapsed().as_secs_f64();
        eprintln!("the copies went {took:.1} s after the start");
        // Let the removal end.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(kept_copies.iter().all(|path| path.exists()));
        assert!(imap_file.exists());
        assert!(!done(&core).await);
        assert_eq!(holding(dir.path(), &plain(&gone)), Vec::<PathBuf>::new());

        // In Sent, each message without a copy opens through OpenPGP, also
        // the one whose subkey expired.
        for sent in gone {
            let message = open(&core, sent.subject, Duration::from_secs(20)).await;
            opens_decrypted(&core, &message, sent).await;
        }
        // The messages that keep their copy show their text and file.
        for sent in [&rotation, &away] {
            let message = open(&core, sent.subject, Duration::from_secs(20)).await;
            opens_plaintext(&core, &message, sent).await;
        }
        // Other mail opens as before.
        let message = open(&core, hello.subject, Duration::from_secs(20)).await;
        opens_plaintext(&core, &message, &hello).await;
        let page = core.list_threads(View::Drafts, None, None, None, None, (None, 10));
        let drafts = page.await.unwrap().threads;
        let thread = drafts.iter().find(|thread| thread.subject == local.subject);
        let thread = core.get_thread(thread.unwrap().id).await.unwrap();
        let saved = core.get_draft(thread.messages[0].id).await.unwrap();
        assert_eq!(saved.body_text, local.text);
        let file = &saved.attachments[0].file_path;
        assert_eq!(std::fs::read(file).unwrap(), local.bytes);
    });

    // The user imports the secret parts again, and starts the app while
    // Gmail does not answer.
    keyring.import(&rotated_secret);
    keyring.import(&lost_secret);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (first, _first) = closed_port();
        let (second, _second) = closed_port();
        let core = restart(dir.path(), [first, second]).await;
        until_gone(&kept_copies, Duration::from_secs(60)).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(done(&core).await);
        assert!(imap_file.exists());
        // Only the file in the folder of the IMAP account holds plaintext.
        let all = [&plan, &expired, &rotation, &away, &report];
        assert_eq!(
            holding(dir.path(), &plain(&all)),
            std::slice::from_ref(&imap_file)
        );

        // What the user sees of these messages while Gmail does not answer:
        // the text of the draft, no files, and no OpenPGP view until the app
        // reads the message from Gmail.
        tokio::time::sleep(Duration::from_secs(5)).await;
        for sent in [&rotation, &away] {
            let thread = sent_thread(&core, sent.subject).await;
            let messages = core.get_thread(thread).await.unwrap().messages;
            let message = messages.iter().find(|message| message.is_outgoing).unwrap();
            assert_ne!(message.body_state, "cached", "{}", sent.subject);
            assert_eq!(message.text_body.as_deref(), Some(sent.text));
            assert_eq!(names(message), Vec::<&str>::new(), "{}", sent.subject);
            let opened = core.open_openpgp_message(message.id).await;
            assert!(opened.is_err(), "{}", sent.subject);
        }

        // Gmail answers again. The messages open through OpenPGP.
        let ports = [
            start_gmail(gmail.clone()).await,
            start_gmail(other.clone()).await,
        ];
        for (account, port) in GMAIL.into_iter().zip(ports) {
            proxy::set_account(account, Some(through(port)));
        }
        let started = Instant::now();
        let synced = core.sync_accounts(Some(&GMAIL)).await;
        eprintln!("the sync after the connection: {synced:?}");
        for sent in [&rotation, &away] {
            let message = open(&core, sent.subject, Duration::from_secs(60)).await;
            opens_decrypted(&core, &message, sent).await;
        }
        eprintln!(
            "readable {:.1} s after Gmail answered again",
            started.elapsed().as_secs_f64()
        );
    });

    // A later start does nothing: it does not even remove a new copy that no
    // message refers to.
    let unused = folder(1).join("gmail-sent-987654.eml");
    std::fs::write(&unused, plan.plaintext()).unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let ports = [
            start_gmail(gmail.clone()).await,
            start_gmail(other.clone()).await,
        ];
        let core = restart(dir.path(), ports).await;
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert!(unused.exists());
        assert!(imap_file.exists());
        for sent in [&plan, &expired, &rotation, &away, &report] {
            let message = open(&core, sent.subject, Duration::from_secs(20)).await;
            opens_decrypted(&core, &message, sent).await;
        }
        let message = open(&core, hello.subject, Duration::from_secs(20)).await;
        opens_plaintext(&core, &message, &hello).await;
    });
}
