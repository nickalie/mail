//! An agent writes a Gmail draft with two files through the real MCP tool
//! calls, and the user sends it, against the local Gmail server of the core
//! tests. In Sent, the message shows both files to the user and to the agent.
//!
//! The app trusts that server through SSL_CERT_FILE, which its verifier reads
//! once per process. Thus the test runs again in a child process that holds
//! only this test, with SSL_CERT_FILE set to the certificate of the server.

use super::*;
use flectar_mail_core::models::{MessageDetail, QueueSendArgs, View};
use gmail_support::{Gmail, start_core, start_gmail, subjects, sync};
use serde_json::{Value, json};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

// Its trust_server() finds the certificate from the folder of the core
// package. This test gives the child process the certificate itself.
#[allow(dead_code)]
#[path = "../../../crates/flectar-mail-core/tests/support/gmail.rs"]
mod gmail_support;

/// The certificate of the local Gmail server.
const CERTIFICATE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/crates/flectar-mail-core/tests/fixtures/tls/gmail.pem"
);

/// Set in the child process that runs the test.
const CHILD: &str = "FLECTAR_MAIL_AGENT_GMAIL_SENT_TEST";

/// The app of an agent, connected to the bridge over MCP.
struct Host {
    write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    calls: u64,
}

impl Host {
    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    async fn receive(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.next_line());
        let line = line.await.expect("an answer in time").unwrap();
        serde_json::from_str(&line.expect("an answer")).unwrap()
    }

    /// Connect to the app that answers agents on `data_dir`.
    async fn connect(data_dir: &std::path::Path) -> Self {
        let (host, bridge_end) = tokio::io::duplex(256 * 1024);
        let bridge = Bridge {
            data_dir: Arc::new(data_dir.to_path_buf()),
        };
        tokio::spawn(async move {
            if let Ok(service) = bridge.serve(tokio::io::split(bridge_end)).await {
                let _ = service.waiting().await;
            }
        });
        let (read, write) = tokio::io::split(host);
        let mut host = Self {
            write,
            lines: BufReader::new(read).lines(),
            calls: 0,
        };
        host.send(json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "test-host", "version": "1.0" },
            },
        }))
        .await;
        host.receive().await;
        host.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        host
    }

    /// Call `tool`. Returns its structured answer, or panics with the text of
    /// its error.
    async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.calls += 1;
        let id = self.calls;
        self.send(json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }))
        .await;
        let mut answer = self.receive().await;
        let result = answer["result"].take();
        assert_eq!(result["isError"], false, "{tool}: {result}");
        result["structuredContent"].clone()
    }
}

/// The names of the files that the message shows.
fn names(message: &MessageDetail) -> Vec<&str> {
    let files = message.attachments.iter().filter(|file| file.is_file());
    files.filter_map(|file| file.filename.as_deref()).collect()
}

#[test]
fn an_agents_gmail_draft_shows_its_files_in_sent() {
    if std::env::var_os(CHILD).is_none() {
        let name = concat!(
            module_path!(),
            "::an_agents_gmail_draft_shows_its_files_in_sent"
        );
        let name = name.split_once("::").unwrap().1;
        let output = Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("SSL_CERT_FILE", CERTIFICATE)
            .env_remove("SSL_CERT_DIR")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(an_agent_writes_and_the_user_sends());
}

async fn an_agent_writes_and_the_user_sends() {
    let gmail = Arc::new(Mutex::new(Gmail::default()));
    let profile = tempfile::tempdir().unwrap();
    let core = start_core(profile.path(), start_gmail(gmail.clone()).await).await;
    let core = Arc::new(core);
    sync(&core).await;
    core.update_agent_access(|access| {
        access.enabled = true;
        access.can_write_drafts = true;
        access.can_attach_files = true;
    })
    .await
    .unwrap();
    let data_dir = flectar_mail_core::config::Paths::for_tests(profile.path()).data_dir;
    let _app = super::super::server::AgentServer::start(
        &tokio::runtime::Handle::current(),
        &data_dir,
        Arc::clone(&core),
    )
    .unwrap();
    let mut agent = Host::connect(&data_dir).await;

    // Two files of the user, in a folder that agents can attach from.
    let home = tempfile::Builder::new()
        .prefix("offers-")
        .tempdir()
        .unwrap();
    let prices = home.path().join("prices.txt");
    std::fs::write(&prices, "Prices for 2027\r\n").unwrap();
    let plan = home.path().join("plan.pdf");
    let mut plan_bytes = b"%PDF-1.7\r\n".to_vec();
    plan_bytes.extend(0..=u8::MAX);
    std::fs::write(&plan, &plan_bytes).unwrap();

    // The agent finds the Gmail account and writes a draft with both files.
    let accounts = agent.call("list_accounts", json!({})).await;
    let gmail_account = accounts["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account.to_string().contains("me@gmail.example"));
    let account_id = gmail_account.expect("the Gmail account")["id"].clone();
    let created = agent
        .call(
            "create_draft",
            json!({
                "account_id": account_id,
                "to": ["buyer@shop.example"],
                "subject": "offer",
                "text": "The prices and the plan are attached.",
                "attach": [prices, plan],
            }),
        )
        .await;
    assert_eq!(created["attachments"], json!(["prices.txt", "plan.pdf"]));
    let draft = created["draft_id"].as_i64().unwrap();
    sync(&core).await;
    assert_eq!(subjects(&core, View::Drafts).await, ["offer"]);

    // The user sends it as it is.
    let queued = core
        .queue_send(QueueSendArgs {
            draft_id: draft,
            send_at: None,
            remind_at: None,
        })
        .await
        .unwrap();
    assert!(core.send_now(queued.action_id).await.unwrap());
    core.wait_for_send(queued.action_id).await.unwrap();
    let sent = gmail.lock().unwrap().drafts["offer"].mime.clone();
    assert!(
        sent.contains("prices.txt") && sent.contains("plan.pdf"),
        "{sent}"
    );

    // The user opens it in Sent and sees its text and both files.
    assert_eq!(subjects(&core, View::Sent).await, ["offer"]);
    let page = core.list_threads(View::Sent, None, None, None, None, (None, 10));
    let thread = page.await.unwrap().threads.remove(0).id;
    let started = Instant::now();
    let message = loop {
        let message = core.get_thread(thread).await.unwrap().messages.remove(0);
        if !names(&message).is_empty() {
            break message;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the sent message has no files: {}",
            message.body_state
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let mut shown = names(&message);
    shown.sort();
    assert_eq!(shown, ["plan.pdf", "prices.txt"]);
    let text = message.text_body.as_deref().unwrap_or_default();
    assert!(
        text.contains("The prices and the plan are attached."),
        "{text}"
    );

    // Each file opens with its own bytes.
    for (name, bytes) in [
        ("plan.pdf", plan_bytes.as_slice()),
        ("prices.txt", b"Prices for 2027\r\n".as_slice()),
    ] {
        let mut files = message.attachments.iter();
        let file = files.find(|file| file.filename.as_deref() == Some(name));
        let opened = core.get_attachment(file.unwrap().id).await.unwrap();
        assert_eq!(std::fs::read(opened).unwrap(), bytes, "{name}");
    }

    // The agent also sees that the sent message has both files.
    let read = agent
        .call("read_message", json!({ "message_id": draft }))
        .await;
    assert_eq!(read["sent_by_user"], true, "{read}");
    let listed = read["attachments"].as_array().unwrap().iter();
    let mut listed = listed
        .map(|file| file["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    listed.sort();
    assert_eq!(listed, ["plan.pdf", "prices.txt"]);
}
