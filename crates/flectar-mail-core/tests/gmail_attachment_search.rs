//! Gmail messages with files stay found by `has:attachment`, and keep their
//! paperclip, after the user opens them and later syncs get them again, after
//! the user sends one, and after the store opens with the flags that an
//! earlier version wrote. Against a local Gmail server.
//! This file keeps to one test, as `support/gmail.rs` explains.
#![cfg(all(desktop, unix, not(target_vendor = "apple")))]

use flectar_mail_core::Core;
use flectar_mail_core::accounts::credentials::DevelopmentFileCredentialStore;
use flectar_mail_core::config::Paths;
use flectar_mail_core::models::{
    ActionKind, ActionTarget, Address, DraftAttachmentIn, PerformActionArgs, QueueSendArgs,
    SaveDraftArgs, ThreadSummary, View, now_ms,
};
use gmail_support::{Gmail, start_core, start_gmail, sync, trust_server};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[allow(dead_code)]
#[path = "support/gmail.rs"]
mod gmail_support;

/// A file part, with the `disposition` that the mail app of the sender gives.
fn file(disposition: &str, name: &str, mime_type: &str) -> String {
    format!(
        "Content-Type: {mime_type}; name=\"{name}\"\r\n\
         Content-Disposition: {disposition}; filename=\"{name}\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQKJSVFT0YK\r\n"
    )
}

/// A message from `from` with the text `text` and the other `parts`.
fn mail(kind: &str, subject: &str, from: &str, text: &str, parts: &[String]) -> String {
    let mut mime = format!(
        "From: {from}\r\nTo: me@gmail.example\r\nSubject: {subject}\r\n\
         Date: Thu, 03 Dec 2026 10:00:00 +0300\r\nMessage-ID: <{subject}@mail.example>\r\n\
         MIME-Version: 1.0\r\nContent-Type: {kind}; boundary=\"b\"\r\n\r\n--b\r\n{text}"
    );
    for part in parts {
        mime += &format!("\r\n--b\r\n{part}");
    }
    mime + "\r\n--b--\r\n"
}

const TEXT: &str = "Content-Type: text/plain; charset=utf-8\r\n\r\nSee the files.\r\n";

/// The conversation `subject` as the list of `view` shows it.
async fn row(core: &Core, view: View, subject: &str) -> ThreadSummary {
    let page = core.list_threads(view, None, Some(1), None, None, (None, 20));
    let threads = page.await.unwrap().threads;
    let found = threads.into_iter().find(|thread| thread.subject == subject);
    found.unwrap_or_else(|| panic!("{subject} is not in {view:?}"))
}

/// Open the conversation `subject` and wait until its body is on this device.
async fn open(core: &Core, view: View, subject: &str) {
    let id = row(core, view, subject).await.id;
    core.get_thread(id).await.unwrap();
    for _ in 0..200 {
        let thread = core.get_thread(id).await.unwrap();
        if thread.messages.iter().all(|m| m.body_state == "cached") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the body of {subject} did not arrive");
}

/// The subjects that a search with `has:attachment` finds, sorted.
async fn found(core: &Core) -> Vec<String> {
    let threads = core
        .search("has:attachment".into(), None, 50)
        .await
        .unwrap();
    let mut subjects = Vec::from_iter(threads.into_iter().map(|t| t.subject));
    subjects.sort();
    subjects
}

/// Whether the list of `view` shows the paperclip of `subject`, and how many
/// files its open conversation lists.
async fn shown(core: &Core, view: View, subject: &str) -> (bool, usize) {
    let row = row(core, view, subject).await;
    let thread = core.get_thread(row.id).await.unwrap();
    let files = thread.messages.iter().flat_map(|m| &m.attachments);
    (row.has_attachments, files.filter(|f| f.is_file()).count())
}

#[test]
fn gmail_mail_with_files_stays_found_by_has_attachment() {
    trust_server();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let gmail = Arc::new(Mutex::new(Gmail::default()));
        {
            let mut gmail = gmail.lock().unwrap();
            let office = ["invoice-29.pdf", "upd-5.pdf", "upd-5.xml"]
                .map(|name| file("attachment", name, "application/pdf"));
            let from = "Office <office@office.example>";
            gmail.deliver(
                "invoice",
                &mail("multipart/mixed", "invoice", from, TEXT, &office),
            );
            // Some mail apps mark a file inline, without a Content-ID.
            let report = [file("inline", "report.pdf", "application/pdf")];
            let from = "Accountant <accountant@yandex.example>";
            gmail.deliver(
                "report",
                &mail("multipart/mixed", "report", from, TEXT, &report),
            );
            // An image that the text shows is not a file.
            let html = "Content-Type: text/html; charset=utf-8\r\n\r\n\
                        <p>Sale</p><img src=\"cid:logo@shop.example\">\r\n";
            let logo = file("inline", "logo.png", "image/png");
            let logo = format!("Content-ID: <logo@shop.example>\r\n{logo}");
            let from = "Shop <news@shop.example>";
            gmail.deliver(
                "sale",
                &mail("multipart/related", "sale", from, html, &[logo]),
            );
            // A draft that the user wrote in another app, with a file.
            let notes = [file("attachment", "notes.pdf", "application/pdf")];
            let from = "me@gmail.example";
            gmail.write(
                "notes",
                &mail("multipart/mixed", "notes", from, TEXT, &notes),
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let core = start_core(dir.path(), start_gmail(gmail.clone()).await).await;
        sync(&core).await;
        for subject in ["invoice", "report", "sale"] {
            open(&core, View::Inbox, subject).await;
        }
        open(&core, View::Drafts, "notes").await;
        assert_eq!(found(&core).await, ["invoice", "notes", "report"]);
        assert_eq!(shown(&core, View::Inbox, "invoice").await, (true, 3));
        assert_eq!(shown(&core, View::Inbox, "report").await, (true, 1));
        assert!(!shown(&core, View::Inbox, "sale").await.0);

        // The user reads the invoice, and another app stars the report. The
        // next sync gets both conversations again, without their files.
        let invoice = row(&core, View::Inbox, "invoice").await.id;
        core.perform_action(PerformActionArgs {
            kind: ActionKind::MarkRead,
            target: ActionTarget::Threads(vec![invoice]),
            params: None,
        })
        .await
        .unwrap();
        gmail.lock().unwrap().change("report", &["STARRED"], &[]);
        sync(&core).await;
        sync(&core).await;
        let labels = |id: &str| Vec::from_iter(gmail.lock().unwrap().drafts[id].labels.clone());
        assert_eq!(labels("invoice"), ["INBOX"]);
        assert!(row(&core, View::Inbox, "report").await.is_starred);
        assert_eq!(found(&core).await, ["invoice", "notes", "report"]);
        assert_eq!(shown(&core, View::Inbox, "invoice").await, (true, 3));
        assert_eq!(shown(&core, View::Inbox, "report").await, (true, 1));
        assert!(!shown(&core, View::Inbox, "sale").await.0);

        // The user sends a file. Later another app stars the sent message,
        // and the next sync gets it again, without its file.
        let offer = dir.path().join("offer.pdf");
        std::fs::write(&offer, "%PDF-1.4\n%%EOF\n").unwrap();
        let draft_id = core
            .save_draft(SaveDraftArgs {
                draft_id: None,
                account_id: 1,
                from: None,
                to: vec![Address {
                    name: None,
                    email: "client@client.example".into(),
                }],
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: "offer".into(),
                body_text: "The offer is attached.".into(),
                body_html: None,
                mode: "new".into(),
                in_reply_to_message_id: None,
                in_reply_to_header: None,
                attachments: vec![DraftAttachmentIn {
                    file_path: offer.to_str().unwrap().into(),
                    filename: "offer.pdf".into(),
                    mime_type: None,
                }],
                request_read_receipt: false,
                importance: Default::default(),
            })
            .await
            .unwrap();
        let queued = core
            .queue_send(QueueSendArgs {
                draft_id,
                send_at: Some(now_ms()),
                remind_at: None,
            })
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(20),
            core.wait_for_send(queued.action_id),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(labels("offer"), ["SENT"]);
        assert!(
            gmail.lock().unwrap().drafts["offer"]
                .mime
                .contains("offer.pdf")
        );
        sync(&core).await;
        // The app reads the body of the sent message again from Gmail, and
        // the open message shows its file.
        open(&core, View::Sent, "offer").await;
        assert_eq!(shown(&core, View::Sent, "offer").await, (true, 1));
        gmail.lock().unwrap().change("offer", &["STARRED"], &[]);
        sync(&core).await;
        assert!(row(&core, View::Sent, "offer").await.is_starred);
        assert_eq!(shown(&core, View::Sent, "offer").await, (true, 1));
        assert_eq!(found(&core).await, ["invoice", "notes", "offer", "report"]);

        // An earlier version stored these flags: a metadata sync set them
        // to 0, and the file that its mail app marks inline was stored as an
        // image of the text.
        core.db
            .write(|conn| {
                conn.execute_batch(
                    "UPDATE messages SET has_attachments = 0
                      WHERE subject IN ('invoice', 'report', 'notes');
                     UPDATE threads SET attachment_count = 0 WHERE id IN
                       (SELECT thread_id FROM messages
                         WHERE subject IN ('invoice', 'report', 'notes'));
                     UPDATE attachments SET is_inline = 1 WHERE message_id IN
                       (SELECT id FROM messages WHERE subject = 'report');",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(found(&core).await, ["offer"]);
        // The open messages still list their files, but the list shows no
        // paperclip.
        assert_eq!(shown(&core, View::Inbox, "invoice").await, (false, 3));
        assert_eq!(shown(&core, View::Inbox, "report").await, (false, 1));

        // The user starts the app again.
        drop(core);
        let credentials = DevelopmentFileCredentialStore::new(dir.path().join("credentials.json"));
        let core = Core::start_mail_ui_with_credentials(
            Paths::for_tests(dir.path()),
            Arc::new(credentials),
        )
        .await
        .unwrap();
        assert_eq!(found(&core).await, ["invoice", "offer", "report"]);
        assert_eq!(shown(&core, View::Inbox, "invoice").await, (true, 3));
        assert_eq!(shown(&core, View::Inbox, "report").await, (true, 1));
        assert!(!shown(&core, View::Inbox, "sale").await.0);
        assert_eq!(shown(&core, View::Sent, "offer").await, (true, 1));
        // A draft gets its flag from the files of the composer, not here.
        assert!(!shown(&core, View::Drafts, "notes").await.0);
    });
}
