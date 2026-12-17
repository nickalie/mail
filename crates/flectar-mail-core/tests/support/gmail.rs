//! A local Gmail server for tests, and an account that uses it.
//!
//! The server answers as Google's reference says Gmail does, and where it says
//! nothing, as the client can least count on.
//!
//! The account reaches Gmail through a proxy of its own, which is that server.
//! The test process trusts its certificate through SSL_CERT_FILE, which only
//! Linux and the BSDs honour. The verifier reads it once per process, so a file
//! that uses this module keeps to one test.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use flectar_mail_core::Core;
use flectar_mail_core::accounts::credentials::{
    CredentialStore, DevelopmentFileCredentialStore, Slot,
};
use flectar_mail_core::config::Paths;
use flectar_mail_core::models::{View, now_ms};
use flectar_mail_core::net::proxy;
use mail_parser::MimeHeaders;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

const CERT: &str = include_str!("../fixtures/tls/gmail.pem");
const KEY: &str = include_str!("../fixtures/tls/server-key.pem");
const FIRST_HISTORY_ID: usize = 100;

/// Trust the certificate of the local server.
pub fn trust_server() {
    let store = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls/gmail.pem");
    // SAFETY: the process has one test, and no other thread runs yet.
    unsafe {
        std::env::set_var("SSL_CERT_FILE", store);
        std::env::remove_var("SSL_CERT_DIR");
    }
}

pub struct Draft {
    /// The id of its message, which each save replaces with a new one.
    message: String,
    /// The id of its thread: its own id, or the thread of the message that a
    /// reply answers.
    thread: String,
    pub mime: String,
    pub labels: BTreeSet<String>,
}

impl Draft {
    fn unsent(&self) -> bool {
        self.labels.contains("DRAFT")
    }
}

/// The drafts on Gmail, the messages sent from them and the mail delivered to
/// the Inbox, by id, which is also the id of their thread unless a reply put
/// them in another one; the threads that changed, in order; the changes the
/// account asked for; a draft that another app discards right after the
/// account next reads it; and how many changes a page of the history holds,
/// when not all of them.
#[derive(Default)]
pub struct Gmail {
    pub drafts: BTreeMap<String, Draft>,
    history: Vec<String>,
    pub calls: Vec<String>,
    pub discarding: Option<String>,
    pub history_page: Option<usize>,
    /// A thread whose next read in the full format gets its answer as the
    /// thread is at that time, but only after the test releases it: a slow
    /// answer of Gmail.
    pub held: Option<Held>,
    /// The same as `held`, but for a read in the metadata format, as a pass
    /// of the history reads a thread that changed.
    pub held_metadata: Option<Held>,
    /// The method and path of every request to the Gmail API, in order.
    pub requests: Vec<String>,
    /// The method and target, with the query, of every request, in order.
    pub targets: Vec<String>,
    /// Gmail says that the account sent too many requests, and names no
    /// time to wait: the account chooses its wait.
    pub limited: bool,
    /// Gmail refuses the access token, as it does after the user took back
    /// the grant.
    pub unauthorized: bool,
}

/// See [`Gmail::held`]. Only some tests hold a read.
#[allow(dead_code)]
pub struct Held {
    pub thread: String,
    pub release: Arc<tokio::sync::Notify>,
}

impl Gmail {
    /// Write draft `id`. As drafts.update does, this replaces its message with
    /// a new one. Google doesn't say whether the new message stays in Trash,
    /// so here it does.
    pub fn write(&mut self, id: &str, mime: &str) {
        let mut labels = BTreeSet::from(["DRAFT".to_owned()]);
        let old = self.drafts.get(id);
        if old.is_some_and(|draft| draft.labels.contains("TRASH")) {
            labels.insert("TRASH".to_owned());
        }
        let thread = old.map_or_else(|| id.to_owned(), |draft| draft.thread.clone());
        self.history.push(thread.clone());
        let draft = Draft {
            message: format!("{id}-{}", self.history.len()),
            thread,
            mime: mime.to_owned(),
            labels,
        };
        self.drafts.insert(id.to_owned(), draft);
    }

    /// Deliver a message to the inbox, unread. Only some tests deliver mail.
    #[allow(dead_code)]
    pub fn deliver(&mut self, id: &str, mime: &str) {
        self.write(id, mime);
        self.drafts.get_mut(id).unwrap().labels =
            BTreeSet::from(["INBOX", "UNREAD"].map(Into::into));
    }

    /// The id for a new draft: its subject, numbered when a draft has that.
    fn new_id(&self, mime: &str) -> String {
        let mail = mail_parser::MessageParser::default().parse(mime).unwrap();
        let subject = mail.subject().unwrap();
        let numbered = (2..).map(|n| format!("{subject}{n}"));
        let mut ids = std::iter::once(subject.to_owned()).chain(numbered);
        ids.find(|id| !self.drafts.contains_key(id)).unwrap()
    }

    /// The draft that has `message` now.
    fn draft_of(&self, message: &str) -> Option<String> {
        let mut drafts = self.drafts.iter();
        let found = drafts.find(|(_, draft)| draft.message == message);
        found.map(|(id, _)| id.clone())
    }

    /// The resource of message `id`, in the full format, or in the metadata
    /// format, which has the headers but not the parts.
    fn message(&self, id: &str, full: bool) -> Value {
        let draft = &self.drafts[id];
        let mail = mail_parser::MessageParser::default()
            .parse(&draft.mime)
            .unwrap();
        let mut payload = part(&mail, 0, String::new(), &draft.message);
        if !full {
            let payload = payload.as_object_mut().unwrap();
            payload.retain(|key, _| ["mimeType", "headers"].contains(&key.as_str()));
        }
        json!({
            "id": draft.message, "threadId": draft.thread, "labelIds": draft.labels,
            "internalDate": now_ms().to_string(),
            "payload": payload,
        })
    }

    /// The contents of the file `attachment` of message `id`.
    fn attachment(&self, id: &str, attachment: &str) -> Value {
        let draft = &self.drafts[id];
        let mail = mail_parser::MessageParser::default()
            .parse(&draft.mime)
            .unwrap();
        let index = attachment.rsplit_once('-').unwrap().1.parse::<usize>();
        let contents = mail.parts[index.unwrap()].contents();
        json!({"size": contents.len(), "data": URL_SAFE_NO_PAD.encode(contents)})
    }

    /// The messages a list with `query` shows, with their ids, or only the
    /// drafts. Gmail leaves out those in Spam and Trash unless the list asks
    /// for them.
    fn listed(&self, query: &str, drafts: bool) -> impl Iterator<Item = (&String, &Draft)> {
        let all = query.split('&').any(|pair| pair == "includeSpamTrash=true");
        self.drafts.iter().filter(move |(_, draft)| {
            (all || !(draft.labels.contains("SPAM") || draft.labels.contains("TRASH")))
                && (!drafts || draft.unsent())
        })
    }

    /// The ids of the messages in thread `thread`.
    fn in_thread<'a>(&'a self, thread: &'a str) -> impl Iterator<Item = &'a String> {
        let drafts = self.drafts.iter();
        drafts.filter_map(move |(id, draft)| (draft.thread == thread).then_some(id))
    }

    /// The release of the read of `target`, when the test holds it, as
    /// [`Gmail::held`] says.
    fn hold(&mut self, method: &str, target: &str) -> Option<Arc<tokio::sync::Notify>> {
        let (path, query) = target.split_once('?')?;
        let thread = path.strip_prefix("/gmail/v1/users/me/threads/")?;
        let held = if query.contains("format=metadata") {
            &mut self.held_metadata
        } else {
            &mut self.held
        };
        let held = held.take_if(|held| method == "GET" && held.thread == thread)?;
        Some(held.release)
    }

    fn history_id(&self) -> String {
        (FIRST_HISTORY_ID + self.history.len()).to_string()
    }

    /// The status and JSON of the answer to one request.
    fn answer(&mut self, method: &str, target: &str, body: &str) -> (u16, Value) {
        self.targets.push(format!("{method} {target}"));
        if target == "/token" {
            return (200, json!({"access_token": "access", "expires_in": 3600}));
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let path = path.strip_prefix("/gmail/v1/users/me/").unwrap_or(path);
        self.requests.push(format!("{method} {path}"));
        if self.unauthorized {
            let message = "Request had invalid authentication credentials.";
            return (401, json!({"error": {"code": 401, "message": message}}));
        }
        if self.limited {
            let message = "User-rate limit exceeded.";
            let reason = json!([{"reason": "userRateLimitExceeded"}]);
            return (
                429,
                json!({"error": {"message": message, "errors": reason}}),
            );
        }
        let parts = path.split('/').collect::<Vec<_>>();
        let missing = (404, json!({"error": {"code": 404, "message": target}}));
        // A request names a message by its id, which a new version changes.
        let full = !query.contains("format=metadata");
        let draft = match parts.as_slice() {
            ["messages", message, ..] => match self.draft_of(message) {
                Some(id) => id,
                None => return missing,
            },
            ["drafts", "send"] => String::new(),
            // A draft that went out is a draft no more.
            ["drafts", id] if !self.drafts.get(*id).is_some_and(Draft::unsent) => return missing,
            ["threads", id, ..] if self.in_thread(id).next().is_none() => return missing,
            ["threads", id, ..] | ["drafts", id] => (*id).to_owned(),
            _ => String::new(),
        };
        let answer = match (method, parts.as_slice()) {
            ("GET", ["profile"]) => json!({"historyId": self.history_id()}),
            ("GET", ["labels"]) => json!({
                "labels": (["INBOX", "SENT", "DRAFT", "TRASH", "SPAM"]
                    .map(|id| json!({"id": id, "name": id, "type": "system"})))
            }),
            ("GET", ["labels", _]) => json!({"messagesUnread": 0}),
            ("GET", ["settings", "sendAs"]) => json!({
                "sendAs": [
                    {"sendAsEmail": "me@gmail.example", "isPrimary": true, "isDefault": true}
                ]
            }),
            ("GET", ["settings", "sendAs", _]) => json!({
                "sendAsEmail": "me@gmail.example", "isPrimary": true
            }),
            ("GET", ["settings", "vacation"]) => json!({}),
            // As on Gmail, a query for a Message-ID gives only its messages.
            ("GET", ["messages"]) => {
                let message_id = query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("q="))
                    .map(decode)
                    .and_then(|q| q.strip_prefix("rfc822msgid:").map(str::to_owned));
                let message_id = message_id.map(|id| id.trim_matches(['<', '>']).to_owned());
                let found = self.listed(query, false).filter(|(_, draft)| {
                    message_id.as_ref().is_none_or(|wanted| {
                        let mail = mail_parser::MessageParser::default().parse(&draft.mime);
                        mail.and_then(|mail| mail.message_id().map(str::to_owned))
                            .is_some_and(|id| id == *wanted)
                    })
                });
                json!({
                    "messages": found
                        .map(|(_, draft)| json!({"id": draft.message, "threadId": draft.thread}))
                        .collect::<Vec<_>>()
                })
            }
            ("GET", ["messages", _]) => self.message(&draft, full),
            ("GET", ["messages", _, "attachments", attachment]) => {
                self.attachment(&draft, attachment)
            }
            ("GET", ["threads", id]) => {
                let ids = self.in_thread(id).cloned().collect::<Vec<_>>();
                let messages = ids.iter().map(|id| self.message(id, full));
                json!({"id": id, "messages": messages.collect::<Vec<_>>()})
            }
            ("GET", ["drafts"]) => json!({
                "drafts": self.listed(query, true)
                    .map(|(id, draft)| json!({"id": id, "message": {"id": draft.message}}))
                    .collect::<Vec<_>>()
            }),
            ("GET", ["drafts", _]) => {
                let found = &self.drafts[&draft];
                let message = json!({"id": found.message, "threadId": found.thread, "labelIds": found.labels});
                if self.discarding.take_if(|id| *id == draft).is_some() {
                    let thread = self.drafts.remove(&draft).unwrap().thread;
                    self.history.push(thread);
                }
                json!({"id": draft, "message": message})
            }
            ("POST", ["drafts"]) | ("PUT", ["drafts", _]) => {
                let body: Value = serde_json::from_str(body).unwrap();
                let raw = body["message"]["raw"].as_str().unwrap();
                let mime = String::from_utf8(URL_SAFE_NO_PAD.decode(raw).unwrap()).unwrap();
                let (call, id) = match method {
                    "PUT" => ("update", draft),
                    _ => ("create", self.new_id(&mime)),
                };
                self.calls.push(format!("{call} {id}"));
                // A new draft joins the thread it names, as a reply does.
                let thread = body["message"]["threadId"].as_str();
                if call == "create"
                    && let Some(thread) = thread.filter(|thread| self.drafts.contains_key(*thread))
                {
                    let draft = Draft {
                        message: String::new(),
                        thread: thread.to_owned(),
                        mime: String::new(),
                        labels: BTreeSet::new(),
                    };
                    self.drafts.insert(id.clone(), draft);
                }
                self.write(&id, &mime);
                let draft = &self.drafts[&id];
                json!({
                    "id": id,
                    "message": {
                        "id": draft.message, "threadId": draft.thread, "labelIds": draft.labels,
                    },
                })
            }
            // drafts.send sends a draft as a new message. Google doesn't say
            // whether one in Trash leaves its sent copy there, so here it does.
            ("POST", ["drafts", "send"]) => {
                let body: Value = serde_json::from_str(body).unwrap();
                let id = body["id"].as_str().unwrap().to_owned();
                let Some(draft) = self.drafts.get_mut(&id) else {
                    return missing;
                };
                draft.message = format!("{id}-sent");
                draft.labels.remove("DRAFT");
                draft.labels.insert("SENT".to_owned());
                let sent = json!({
                    "id": draft.message, "threadId": draft.thread, "labelIds": draft.labels,
                });
                let thread = draft.thread.clone();
                self.calls.push(format!("send {id}"));
                self.history.push(thread);
                sent
            }
            // A page token is the place in the history where its page
            // starts. Google's reference says the history has more as long
            // as a page comes with one, and nothing of how full a page is,
            // so a full page here always comes with one.
            ("GET", ["history"]) => {
                let asked = |name: &str| query.split('&').find_map(|pair| pair.strip_prefix(name));
                let start = asked("startHistoryId=").unwrap();
                let seen = start.parse::<usize>().unwrap() - FIRST_HISTORY_ID;
                let from = asked("pageToken=").map_or(seen, |token| token.parse().unwrap());
                let page = self.history_page.unwrap_or(usize::MAX);
                let changed = self.history[from..]
                    .iter()
                    .take(page)
                    .map(|id| json!({"messages": [{"id": id, "threadId": id}]}))
                    .collect::<Vec<_>>();
                let mut answer = json!({"historyId": self.history_id()});
                if changed.len() == page {
                    answer["nextPageToken"] = json!((from + page).to_string());
                }
                answer["history"] = json!(changed);
                answer
            }
            // Gmail keeps the DRAFT label of a draft in Trash.
            ("POST", ["messages", _, "trash"]) => {
                self.calls.push(format!("trash {draft}"));
                self.change(&draft, &["TRASH"], &[]);
                self.message(&draft, true)
            }
            ("POST", ["messages", _, "untrash"]) => {
                self.calls.push(format!("untrash {draft}"));
                self.change(&draft, &[], &["TRASH"]);
                self.message(&draft, true)
            }
            // "You can't apply labels to draft messages", Google's labels
            // guide says, and nothing says a client may take one off.
            ("POST", ["messages", _, "modify"]) if self.drafts[&draft].unsent() => {
                self.calls.push(format!("modify {draft}"));
                let error = json!({
                    "code": 400, "message": "Invalid label", "status": "INVALID_ARGUMENT",
                    "errors": [{"domain": "global", "reason": "invalidArgument"}],
                });
                return (400, json!({ "error": error }));
            }
            // The labels of other mail change as the account asks.
            ("POST", ["messages" | "threads", _, "modify"]) => {
                self.calls.push(format!("modify {draft}"));
                let body: Value = serde_json::from_str(body).unwrap();
                let labels = |key: &str| {
                    let labels = body[key].as_array().into_iter().flatten();
                    labels.map(|id| id.as_str().unwrap()).collect::<Vec<_>>()
                };
                let (add, remove) = (labels("addLabelIds"), labels("removeLabelIds"));
                self.change(&draft, &add, &remove);
                json!({})
            }
            _ => {
                if method != "GET" {
                    self.calls.push(format!("{method} {path}"));
                }
                return missing;
            }
        };
        (200, answer)
    }

    pub fn change(&mut self, id: &str, add: &[&str], remove: &[&str]) {
        let draft = self.drafts.get_mut(id).unwrap();
        let labels = &mut draft.labels;
        labels.extend(add.iter().map(|label| (*label).to_owned()));
        labels.retain(|label| !remove.contains(&label.as_str()));
        let thread = draft.thread.clone();
        self.history.push(thread);
    }
}

/// A value of a URL query, decoded.
fn decode(value: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = value.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        match byte {
            b'+' => bytes.push(b' '),
            b'%' if rest.len() >= 2 => {
                let hex = std::str::from_utf8(&rest[..2]).unwrap();
                bytes.push(u8::from_str_radix(hex, 16).unwrap());
                rest = &rest[2..];
            }
            _ => bytes.push(byte),
        }
    }
    String::from_utf8(bytes).unwrap()
}

/// Part `index` of `mail` as Gmail gives it in the full format, with the id
/// `part_id`. A part with a file name gives its contents through the
/// attachments of message `message`, as Gmail does for files.
fn part(mail: &mail_parser::Message, index: usize, part_id: String, message: &str) -> Value {
    let part = &mail.parts[index];
    let raw = mail.raw_message.as_ref();
    // As on Gmail, the value of a header comes unfolded.
    let headers = part.headers().iter().map(|header| {
        let value = &raw[header.offset_start as usize..header.offset_end as usize];
        let value = String::from_utf8_lossy(value);
        let lines = value.lines().map(str::trim).filter(|line| !line.is_empty());
        json!({"name": header.name.as_str(), "value": lines.collect::<Vec<_>>().join(" ")})
    });
    let mime_type = part.content_type().map_or("text/plain".to_owned(), |kind| {
        let subtype = kind.subtype().unwrap_or("plain");
        format!("{}/{subtype}", kind.ctype()).to_ascii_lowercase()
    });
    let filename = part.attachment_name().unwrap_or_default();
    let mut resource = json!({
        "partId": part_id, "mimeType": mime_type, "filename": filename,
        "headers": headers.collect::<Vec<_>>(),
    });
    let contents = part.contents();
    resource["body"] = if let Some(children) = part.sub_parts() {
        let prefix = if part_id.is_empty() {
            String::new()
        } else {
            format!("{part_id}.")
        };
        let children = children.iter().enumerate().map(|(number, child)| {
            self::part(mail, *child as usize, format!("{prefix}{number}"), message)
        });
        resource["parts"] = Value::Array(children.collect());
        json!({"size": 0})
    } else if filename.is_empty() {
        json!({"size": contents.len(), "data": URL_SAFE_NO_PAD.encode(contents)})
    } else {
        json!({"size": contents.len(), "attachmentId": format!("{message}-{index}")})
    };
    resource
}

/// The lines of an HTTP head, without the blank one, and its body.
async fn read_request(
    stream: &mut BufReader<impl AsyncRead + Unpin>,
) -> std::io::Result<(Vec<String>, String)> {
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        head.push(line.to_owned());
    }
    let length = head
        .iter()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.trim().parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    Ok((head, String::from_utf8(body).unwrap()))
}

/// Answer one request that comes through a tunnel, as from an HTTP proxy.
async fn serve(
    tcp: TcpStream,
    acceptor: TlsAcceptor,
    gmail: Arc<Mutex<Gmail>>,
) -> std::io::Result<()> {
    let mut tcp = BufReader::new(tcp);
    read_request(&mut tcp).await?;
    tcp.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await?;
    let mut tls = BufReader::new(acceptor.accept(tcp).await?);
    let (head, body) = read_request(&mut tls).await?;
    let Some((method, rest)) = head.first().and_then(|line| line.split_once(' ')) else {
        return Ok(());
    };
    let target = rest.split(' ').next().unwrap();
    let (status, kind, answer) = if target == "/batch/gmail/v1" {
        let mut parts = String::new();
        for line in body.lines().filter(|line| line.starts_with("GET ")) {
            let target = line.split(' ').nth(1).unwrap();
            let (status, answer) = gmail.lock().unwrap().answer("GET", target, "");
            parts += &format!(
                "--part\r\nContent-Type: application/http\r\n\r\n\
                 HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\n\r\n{answer}\r\n"
            );
        }
        (
            200,
            "multipart/mixed; boundary=part",
            parts + "--part--\r\n",
        )
    } else {
        let (answer, held) = {
            let mut gmail = gmail.lock().unwrap();
            let held = gmail.hold(method, target);
            (gmail.answer(method, target, &body), held)
        };
        if let Some(release) = held {
            release.notified().await;
        }
        let (status, answer) = answer;
        (status, "application/json", answer.to_string())
    };
    let head = format!(
        "HTTP/1.1 {status} Status\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        answer.len()
    );
    tls.write_all((head + &answer).as_bytes()).await?;
    tls.shutdown().await
}

/// Serve `gmail` on a port of this computer.
pub async fn start_gmail(gmail: Arc<Mutex<Gmail>>) -> u16 {
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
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
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(serve(tcp, acceptor.clone(), gmail.clone()));
        }
    });
    port
}

/// A Gmail account (1) that `port` serves, and an IMAP account (2).
pub async fn start_core(dir: &std::path::Path, port: u16) -> Core {
    let credentials = DevelopmentFileCredentialStore::new(dir.join("credentials.json"));
    let sign_in = json!({"version": 1, "refresh_token": "refresh", "client_id": "client"});
    credentials
        .store(1, Slot::OAuthBundle, &sign_in.to_string())
        .unwrap();
    let core = Core::start_mail_ui_with_credentials(Paths::for_tests(dir), Arc::new(credentials))
        .await
        .unwrap();
    core.db
        .write(|conn| {
            conn.execute_batch(
                "INSERT INTO accounts
                   (id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json)
                 VALUES
                   (1,'me@gmail.example','gmail','oauth2','me','127.0.0.1',1,'127.0.0.1',1,0,'gmail','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}'),
                   (2,'me@work.example','generic','password','me','127.0.0.1',1,'127.0.0.1',1,0,'imap','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}');
                 INSERT INTO folders (account_id,path,role) VALUES (2,'Drafts','drafts');",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let server = proxy::ManualProxy {
        kind: proxy::ProxyKind::Http,
        host: "127.0.0.1".into(),
        port,
        user: String::new(),
        bypass: String::new(),
    };
    let own = proxy::AccountOverride::Own(proxy::Manual::new(&server, None));
    proxy::set_account(1, Some(own));
    core.start_accounts_now().await;
    core
}

/// Check the Gmail account for mail, as its "Sync now" does.
pub async fn sync(core: &Core) {
    core.sync_accounts(Some(&[1])).await.unwrap();
}

/// The subjects in `view` of all accounts together, sorted.
pub async fn subjects(core: &Core, view: View) -> Vec<String> {
    let page = core.list_threads(view, None, None, None, None, (None, 10));
    let threads = page.await.unwrap().threads;
    let mut subjects = threads.into_iter().map(|t| t.subject).collect::<Vec<_>>();
    subjects.sort();
    subjects
}
