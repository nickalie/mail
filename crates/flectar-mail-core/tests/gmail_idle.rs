//! A Gmail account gets new mail within seconds of Gmail's IMAP IDLE push
//! (#677), against a local Gmail server and a local IMAP server, while its
//! check interval is an hour. The push starts the pass the timer starts, and
//! when that pass finds nothing new, one more a few seconds later. The
//! account reaches both servers through its own proxy, because it connects
//! only to Gmail's own IMAP server.
//! This file keeps to one test, as `support/gmail.rs` explains.
#![cfg(all(desktop, unix, not(target_vendor = "apple")))]

use flectar_mail_core::Core;
use flectar_mail_core::accounts::credentials::{
    CredentialStore, DevelopmentFileCredentialStore, Slot,
};
use flectar_mail_core::config::Paths;
use flectar_mail_core::models::View;
use flectar_mail_core::net::proxy;
use gmail_support::{Gmail, start_gmail, subjects, sync, trust_server};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

#[allow(dead_code)]
#[path = "support/gmail.rs"]
mod gmail_support;

/// Names Gmail's IMAP server, which the test process trusts.
const CERT: &str = include_str!("fixtures/tls/gmail.pem");
const KEY: &str = include_str!("fixtures/tls/server-key.pem");

/// A local IMAP server with Gmail's Inbox. It records every command, tells
/// on `idling` when a client waits in IDLE, and sends that client the lines
/// sent on the returned sender.
async fn start_imap(
    commands: Arc<Mutex<Vec<String>>>,
    idling: mpsc::UnboundedSender<()>,
) -> (u16, mpsc::UnboundedSender<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (push, mut pushes) = mpsc::unbounded_channel::<String>();
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from_pem_slice(CERT.as_bytes()).unwrap()],
        PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap(),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(acceptor.accept(tcp).await.unwrap());
        stream
            .write_all(b"* OK [CAPABILITY IMAP4rev1 IDLE AUTH=XOAUTH2] Gimap ready\r\n")
            .await
            .unwrap();
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).await.unwrap() == 0 {
                return;
            }
            let (tag, command) = line.trim_end().split_once(' ').unwrap();
            let tag = tag.to_owned();
            commands.lock().unwrap().push(command.to_owned());
            let answer = match command.split(' ').next().unwrap() {
                "AUTHENTICATE" => {
                    stream.write_all(b"+ \r\n").await.unwrap();
                    let mut response = String::new();
                    stream.read_line(&mut response).await.unwrap();
                    format!("{tag} OK me@gmail.example authenticated (Success)\r\n")
                }
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 IDLE\r\n{tag} OK Success\r\n"),
                "EXAMINE" => format!(
                    "* FLAGS (\\Seen)\r\n* OK [UIDVALIDITY 3] UIDs valid.\r\n* 0 EXISTS\r\n\
                     {tag} OK [READ-ONLY] INBOX selected. (Success)\r\n"
                ),
                "IDLE" => {
                    stream.write_all(b"+ idling\r\n").await.unwrap();
                    idling.send(()).unwrap();
                    let mut done = String::new();
                    loop {
                        tokio::select! {
                            read = stream.read_line(&mut done) => {
                                if read.unwrap() == 0 {
                                    return;
                                }
                                break;
                            }
                            Some(push) = pushes.recv() => {
                                stream.write_all(format!("{push}\r\n").as_bytes()).await.unwrap();
                            }
                        }
                    }
                    commands.lock().unwrap().push(done.trim_end().to_owned());
                    format!("{tag} OK IDLE terminated (Success)\r\n")
                }
                "LOGOUT" => format!("* BYE LOGOUT Requested\r\n{tag} OK 73 good day (Success)\r\n"),
                _ => format!("{tag} BAD Unknown command\r\n"),
            };
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    (port, push)
}

/// The account's proxy. It sends the tunnel to Gmail's IMAP server to the
/// local IMAP server on `imap`, and counts it in `imap_tunnels`. It sends
/// every other tunnel to the local Gmail server on `gmail`.
async fn start_proxy(gmail: u16, imap: u16, imap_tunnels: Arc<AtomicUsize>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let imap_tunnels = imap_tunnels.clone();
            tokio::spawn(async move {
                let _ = tunnel(tcp, gmail, imap, &imap_tunnels).await;
            });
        }
    });
    port
}

async fn tunnel(
    tcp: TcpStream,
    gmail: u16,
    imap: u16,
    imap_tunnels: &AtomicUsize,
) -> std::io::Result<()> {
    let mut client = BufReader::new(tcp);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if client.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        head += &line;
        if line == "\r\n" {
            break;
        }
    }
    let mut server = if head.starts_with("CONNECT imap.gmail.com:993 ") {
        imap_tunnels.fetch_add(1, Ordering::SeqCst);
        client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await?;
        TcpStream::connect(("127.0.0.1", imap)).await?
    } else {
        // The local Gmail server answers the request itself.
        let mut server = TcpStream::connect(("127.0.0.1", gmail)).await?;
        server.write_all(head.as_bytes()).await?;
        server
    };
    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

/// A Gmail account that checks every hour and reaches its servers through
/// the proxy on `proxy`.
async fn start_core(dir: &std::path::Path, proxy: u16) -> Core {
    let credentials = DevelopmentFileCredentialStore::new(dir.join("credentials.json"));
    let sign_in = json!({"version": 1, "refresh_token": "refresh", "client_id": "client"});
    credentials
        .store(1, Slot::OAuthBundle, &sign_in.to_string())
        .unwrap();
    let core = Core::start_mail_ui_with_credentials(Paths::for_tests(dir), Arc::new(credentials))
        .await
        .unwrap();
    let settings = json!({
        "connection": {"incomingSecurity": "tls", "smtpSecurity": "tls"},
        "checkInterval": {"minutes": 60},
    })
    .to_string();
    // The account never connects to the IMAP server that it stores.
    core.db
        .write(move |conn| {
            conn.execute(
                "INSERT INTO accounts
                   (id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json)
                 VALUES
                   (1,'me@gmail.example','gmail','oauth2','me@gmail.example','127.0.0.1',1,'127.0.0.1',1,0,'gmail',?1)",
                rusqlite::params![settings],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let server = proxy::ManualProxy {
        kind: proxy::ProxyKind::Http,
        host: "127.0.0.1".into(),
        port: proxy,
        user: String::new(),
        bypass: String::new(),
    };
    let own = proxy::AccountOverride::Own(proxy::Manual::new(&server, None));
    proxy::set_account(1, Some(own));
    core.start_accounts_now().await;
    core
}

fn requests(gmail: &Mutex<Gmail>) -> Vec<String> {
    gmail.lock().unwrap().requests.clone()
}

/// How many times the account read Gmail's history.
fn history_reads(gmail: &Mutex<Gmail>) -> usize {
    let requests = requests(gmail);
    requests
        .iter()
        .filter(|request| *request == "GET history")
        .count()
}

/// Wait until the account read Gmail's history `count` times.
async fn read_history(gmail: &Mutex<Gmail>, count: usize) {
    let read = tokio::time::timeout(Duration::from_secs(15), async {
        while history_reads(gmail) < count {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    read.await
        .unwrap_or_else(|_| panic!("history read {count} times: {:?}", requests(gmail)));
}

/// Wait until the drafts are `expected`.
async fn shows(core: &Core, expected: &[&str]) {
    let shown = tokio::time::timeout(Duration::from_secs(15), async {
        while subjects(core, View::Drafts).await != expected {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    shown
        .await
        .unwrap_or_else(|_| panic!("never showed {expected:?}"));
}

#[test]
fn an_idle_push_brings_new_gmail_mail_without_a_check() {
    trust_server();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let gmail = Arc::new(Mutex::new(Gmail::default()));
        let mime = "Subject: holiday\r\nFrom: me@gmail.example\r\n\r\nHello";
        gmail.lock().unwrap().write("holiday", mime);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let (idling, mut idles) = mpsc::unbounded_channel();
        let (imap, push) = start_imap(commands.clone(), idling).await;
        let imap_tunnels = Arc::new(AtomicUsize::new(0));
        let gmail_port = start_gmail(gmail.clone()).await;
        let proxy = start_proxy(gmail_port, imap, imap_tunnels.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let core = start_core(dir.path(), proxy).await;
        sync(&core).await;
        assert_eq!(subjects(&core, View::Drafts).await, ["holiday"]);

        // Once a pass reached Gmail, the account waits in IDLE.
        let waited = tokio::time::timeout(Duration::from_secs(30), idles.recv());
        waited.await.unwrap().unwrap();
        let mime = "Subject: lunch\r\nFrom: me@gmail.example\r\n\r\nAt noon";
        gmail.lock().unwrap().write("lunch", mime);
        tokio::time::sleep(Duration::from_secs(1)).await;
        // Nothing checks Gmail for the next hour.
        assert_eq!(subjects(&core, View::Drafts).await, ["holiday"]);

        let before = requests(&gmail).len();
        push.send("* 1 EXISTS".into()).unwrap();
        shows(&core, &["holiday", "lunch"]).await;
        // The pass the timer starts: it does not read the sender addresses
        // and automatic replies again, as "Sync now" does.
        let since = requests(&gmail).split_off(before);
        assert!(since.contains(&"GET history".to_owned()), "{since:?}");
        assert!(
            !since.iter().any(|request| request.contains("settings")),
            "{since:?}"
        );

        // Gmail's History API can be a moment behind its IMAP server: the
        // pass after the push finds nothing, and one more a few seconds
        // later finds the mail.
        let before = history_reads(&gmail);
        push.send("* 2 EXISTS".into()).unwrap();
        read_history(&gmail, before + 1).await;
        let mime = "Subject: dinner\r\nFrom: me@gmail.example\r\n\r\nAt eight";
        gmail.lock().unwrap().write("dinner", mime);
        shows(&core, &["dinner", "holiday", "lunch"]).await;

        // Only one more: a push with no new mail behind it reads Gmail's
        // history twice, then waits for the next check.
        let before = history_reads(&gmail);
        push.send("* 3 EXISTS".into()).unwrap();
        read_history(&gmail, before + 2).await;
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert_eq!(history_reads(&gmail), before + 2, "{:?}", requests(&gmail));

        // A push does not end a wait after Gmail said that the account sent
        // too many requests, also when Gmail named no time and the account
        // chose the wait.
        gmail.lock().unwrap().limited = true;
        let before = requests(&gmail).len();
        push.send("* 4 EXISTS".into()).unwrap();
        let asked = tokio::time::timeout(Duration::from_secs(15), async {
            while requests(&gmail).len() == before {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        asked.await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let before = requests(&gmail);
        push.send("* 5 EXISTS".into()).unwrap();
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(requests(&gmail), before);

        // When the account needs a new sign-in, the connection closes and
        // stays closed. "Sync now" ends the wait that the account chose.
        {
            let mut gmail = gmail.lock().unwrap();
            gmail.limited = false;
            gmail.unauthorized = true;
        }
        let refused = core.sync_accounts(Some(&[1])).await;
        assert!(refused.is_err(), "{:?}", requests(&gmail));
        let closed = tokio::time::timeout(Duration::from_secs(15), async {
            while commands.lock().unwrap().last().map(String::as_str) != Some("LOGOUT") {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        closed
            .await
            .unwrap_or_else(|_| panic!("no LOGOUT: {:?}", commands.lock().unwrap()));
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(imap_tunnels.load(Ordering::SeqCst), 1);

        // The connection only waited: it never read or changed mail.
        let commands = commands.lock().unwrap().clone();
        for command in &commands {
            let verb = command.split(' ').next().unwrap();
            assert!(
                [
                    "AUTHENTICATE",
                    "CAPABILITY",
                    "ID",
                    "EXAMINE",
                    "IDLE",
                    "DONE",
                    "LOGOUT"
                ]
                .contains(&verb),
                "{command} in {commands:?}"
            );
        }
        assert!(
            commands
                .iter()
                .any(|command| command == "EXAMINE INBOX" || command == "EXAMINE \"INBOX\""),
            "{commands:?}"
        );
    });
}
