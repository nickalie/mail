//! A local IMAP server with fictional mail, for the tests of agents that need
//! a real sync. The app starts, quits and starts again on one profile, as it
//! does for a user.

use super::*;
use flectar_mail_core::models::MailHistory;
use std::sync::Mutex;
use tokio::net::TcpListener;

mod mail_servers;

/// What the server says when it turns an account away. Agents must never
/// get these words.
const SERVER_WORDS: &str = "Mailbox QA-7731 is closed for maintenance, call the desk at 0100";

/// One message on the server.
#[derive(Clone)]
struct ServerMessage {
    uid: u32,
    subject: &'static str,
    date: chrono::DateTime<chrono::Utc>,
    seen: bool,
    /// The Message-ID of a message with copies in more folders, or "" for
    /// none. Else the folder and the UID make it.
    message_id: Option<&'static str>,
}

impl ServerMessage {
    fn new(uid: u32, subject: &'static str, days_old: i64, seen: bool) -> Self {
        Self {
            uid,
            subject,
            date: chrono::Utc::now() - chrono::Duration::days(days_old),
            seen,
            message_id: None,
        }
    }

    fn header(&self, folder: &str) -> String {
        let message_id = match self.message_id {
            Some("") => String::new(),
            Some(id) => format!("Message-ID: <{id}@coverage.example>\r\n"),
            None => format!(
                "Message-ID: <{}-{}@coverage.example>\r\n",
                folder.to_ascii_lowercase(),
                self.uid
            ),
        };
        format!(
            "{message_id}\
             From: Ana Ruiz <ana@coverage.example>\r\n\
             To: reader@coverage.example\r\n\
             Subject: {}\r\n\
             Date: {}\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\r\n",
            self.subject,
            self.date.to_rfc2822()
        )
    }

    fn text(&self) -> String {
        format!("About {}.\r\n", self.subject)
    }
}

struct ServerFolder {
    name: &'static str,
    attributes: &'static str,
    messages: Vec<ServerMessage>,
}

impl ServerFolder {
    fn next_uid(&self) -> u32 {
        self.messages.iter().map(|m| m.uid).max().unwrap_or(0) + 1
    }

    fn unseen(&self) -> usize {
        self.messages.iter().filter(|m| !m.seen).count()
    }
}

/// The mail of the server. Each user has the same mail.
struct ServerMail {
    folders: Vec<ServerFolder>,
    /// Users that the server turns away, with the reply code.
    refused: Vec<(&'static str, &'static str)>,
}

/// A local IMAP server, without encryption, as far as the sync of Flectar
/// Mail uses one.
#[derive(Clone)]
struct ImapServer {
    port: u16,
    mail: Arc<Mutex<ServerMail>>,
}

impl ImapServer {
    /// An Inbox with an old unread message, a read message and an unread
    /// message, and an Archive with one message.
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            mail: Arc::new(Mutex::new(ServerMail {
                folders: vec![
                    ServerFolder {
                        name: "INBOX",
                        attributes: "\\HasNoChildren",
                        messages: vec![
                            ServerMessage::new(1, "Old invoice", 400, false),
                            ServerMessage::new(2, "Plans", 2, true),
                            ServerMessage::new(3, "Lunch", 1, false),
                        ],
                    },
                    ServerFolder {
                        name: "Archive",
                        attributes: "\\HasNoChildren \\Archive",
                        messages: vec![ServerMessage::new(1, "Filed report", 3, false)],
                    },
                ],
                refused: Vec::new(),
            })),
        };
        let serving = server.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serving.clone().serve(stream));
            }
        });
        server
    }

    /// Puts `messages` in `folder` in place of its mail.
    fn replace(&self, folder: &str, messages: Vec<ServerMessage>) {
        let mut mail = self.mail.lock().unwrap();
        mail.folders
            .iter_mut()
            .find(|f| f.name == folder)
            .unwrap()
            .messages = messages;
    }

    fn refuse(&self, user: &'static str, code: &'static str) {
        self.mail.lock().unwrap().refused.push((user, code));
    }

    async fn serve(self, stream: tokio::net::TcpStream) {
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        if write
            .write_all(b"* OK [CAPABILITY IMAP4rev1 UIDPLUS SPECIAL-USE] Stub ready\r\n")
            .await
            .is_err()
        {
            return;
        }
        let mut selected = None::<String>;
        loop {
            let Some(command) = read_command(&mut read, &mut write).await else {
                return;
            };
            let (tag, rest) = command.split_once(' ').unwrap_or((&command, ""));
            let (verb, arguments) = rest.split_once(' ').unwrap_or((rest, ""));
            let ok = format!("{tag} OK done\r\n");
            let reply = match verb.to_ascii_uppercase().as_str() {
                "CAPABILITY" => {
                    format!("* CAPABILITY IMAP4rev1 UIDPLUS SPECIAL-USE\r\n{ok}")
                }
                "LOGIN" => {
                    let user = unquote(arguments.split(' ').next().unwrap_or_default());
                    let refused = self.mail.lock().unwrap().refused.clone();
                    match refused.iter().find(|(name, _)| *name == user) {
                        Some((_, code)) => format!("{tag} NO [{code}] {SERVER_WORDS}\r\n"),
                        None => ok,
                    }
                }
                verb @ ("LIST" | "LSUB") => {
                    let mail = self.mail.lock().unwrap();
                    let mut lines = String::new();
                    for folder in &mail.folders {
                        lines.push_str(&format!(
                            "* {verb} ({}) \"/\" \"{}\"\r\n",
                            folder.attributes, folder.name
                        ));
                    }
                    lines + &ok
                }
                "NAMESPACE" => format!("* NAMESPACE ((\"\" \"/\")) NIL NIL\r\n{ok}"),
                "SELECT" | "EXAMINE" => {
                    let name = unquote(arguments);
                    let mail = self.mail.lock().unwrap();
                    match mail
                        .folders
                        .iter()
                        .find(|f| f.name.eq_ignore_ascii_case(&name))
                    {
                        Some(folder) => {
                            selected = Some(folder.name.to_owned());
                            format!(
                                "* FLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft)\r\n\
                                 * OK [PERMANENTFLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft)] ok\r\n\
                                 * {} EXISTS\r\n* 0 RECENT\r\n\
                                 * OK [UIDVALIDITY 7] ok\r\n* OK [UIDNEXT {}] ok\r\n\
                                 {tag} OK [READ-WRITE] done\r\n",
                                folder.messages.len(),
                                folder.next_uid()
                            )
                        }
                        None => format!("{tag} NO [NONEXISTENT] no such folder\r\n"),
                    }
                }
                "STATUS" => {
                    let name = unquote(arguments.rsplit_once(" (").map_or(arguments, |p| p.0));
                    let mail = self.mail.lock().unwrap();
                    match mail
                        .folders
                        .iter()
                        .find(|f| f.name.eq_ignore_ascii_case(&name))
                    {
                        Some(folder) => format!(
                            "* STATUS \"{}\" (MESSAGES {} UIDNEXT {} UNSEEN {} UIDVALIDITY 7)\r\n{ok}",
                            folder.name,
                            folder.messages.len(),
                            folder.next_uid(),
                            folder.unseen()
                        ),
                        None => format!("{tag} NO [NONEXISTENT] no such folder\r\n"),
                    }
                }
                "UID" => {
                    let (what, arguments) = arguments.split_once(' ').unwrap_or((arguments, ""));
                    match what.to_ascii_uppercase().as_str() {
                        "SEARCH" => self.search(selected.as_deref(), arguments, true) + &ok,
                        "FETCH" => self.fetch(selected.as_deref(), arguments, true) + &ok,
                        _ => ok,
                    }
                }
                "SEARCH" => self.search(selected.as_deref(), arguments, false) + &ok,
                "FETCH" => self.fetch(selected.as_deref(), arguments, false) + &ok,
                "LOGOUT" => {
                    let _ = write
                        .write_all(format!("* BYE bye\r\n{ok}").as_bytes())
                        .await;
                    return;
                }
                "NOOP" | "CHECK" | "CLOSE" | "UNSELECT" | "ENABLE" | "ID" => ok,
                _ => format!("{tag} BAD unknown command\r\n"),
            };
            if write.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    /// The messages of the open folder, with their numbers in it.
    fn messages(&self, selected: Option<&str>) -> Vec<(u32, ServerMessage)> {
        let mail = self.mail.lock().unwrap();
        let Some(folder) = selected.and_then(|name| mail.folders.iter().find(|f| f.name == name))
        else {
            return Vec::new();
        };
        let mut messages = folder.messages.clone();
        messages.sort_by_key(|message| message.uid);
        (1..).zip(messages).collect()
    }

    fn search(&self, selected: Option<&str>, criteria: &str, by_uid: bool) -> String {
        let messages = self.messages(selected);
        let highest_uid = messages.last().map_or(0, |(_, m)| m.uid);
        let mut words = criteria.split_whitespace();
        let mut hits = messages.clone();
        // The keys of one search for headers are joined by OR.
        let mut headers = None::<Vec<String>>;
        while let Some(word) = words.next() {
            match word.to_ascii_uppercase().as_str() {
                "UID" => {
                    let set = words.next().unwrap_or_default().to_owned();
                    hits.retain(|(_, m)| in_set(&set, m.uid, highest_uid));
                }
                "SINCE" => {
                    let day = imap_day(words.next().unwrap_or_default());
                    hits.retain(|(_, m)| m.date.date_naive() >= day);
                }
                "BEFORE" => {
                    let day = imap_day(words.next().unwrap_or_default());
                    hits.retain(|(_, m)| m.date.date_naive() < day);
                }
                "UNSEEN" => hits.retain(|(_, m)| !m.seen),
                "SEEN" => hits.retain(|(_, m)| m.seen),
                "HEADER" => {
                    let name = words.next().unwrap_or_default();
                    let value = unquote(words.next().unwrap_or_default());
                    headers
                        .get_or_insert_default()
                        .push(format!("{name}: {value}"));
                }
                "CHARSET" => {
                    words.next();
                }
                "TEXT" => {
                    let word = unquote(words.next().unwrap_or_default()).to_lowercase();
                    hits.retain(|(_, m)| m.subject.to_lowercase().contains(&word));
                }
                _ => {}
            }
        }
        if let Some(headers) = headers {
            hits.retain(|(_, m)| {
                let header = m.header(selected.unwrap_or_default());
                headers.iter().any(|wanted| header.contains(wanted))
            });
        }
        let numbers = hits
            .iter()
            .map(|(number, m)| if by_uid { m.uid } else { *number }.to_string())
            .collect::<Vec<_>>();
        format!("* SEARCH {}\r\n", numbers.join(" "))
    }

    fn fetch(&self, selected: Option<&str>, arguments: &str, by_uid: bool) -> String {
        let folder = selected.unwrap_or_default();
        let messages = self.messages(selected);
        let (set, items) = arguments.split_once(' ').unwrap_or((arguments, ""));
        let highest = if by_uid {
            messages.last().map_or(0, |(_, m)| m.uid)
        } else {
            u32::try_from(messages.len()).unwrap()
        };
        let mut reply = String::new();
        for (number, message) in &messages {
            if !in_set(set, if by_uid { message.uid } else { *number }, highest) {
                continue;
            }
            let header = message.header(folder);
            let text = message.text();
            let whole = format!("{header}{text}");
            let mut fields = vec![format!("UID {}", message.uid)];
            for item in fetch_items(items) {
                let upper = item.to_ascii_uppercase();
                let field = match upper.as_str() {
                    "UID" => continue,
                    "FLAGS" => format!("FLAGS ({})", if message.seen { "\\Seen" } else { "" }),
                    "INTERNALDATE" => format!(
                        "INTERNALDATE \"{}\"",
                        message.date.format("%d-%b-%Y %H:%M:%S +0000")
                    ),
                    "RFC822.SIZE" => format!("RFC822.SIZE {}", whole.len()),
                    "BODYSTRUCTURE" | "BODY" => format!(
                        "BODYSTRUCTURE (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\") NIL NIL \"7BIT\" {} 1)",
                        text.len()
                    ),
                    _ if upper.starts_with("BODY") && upper.contains('[') => {
                        let open = item.find('[').unwrap();
                        let close = item.find(']').unwrap();
                        let section = &item[open + 1..close];
                        let partial = item[close + 1..].trim_matches(|c| c == '<' || c == '>');
                        let upper_section = section.to_ascii_uppercase();
                        let contents = if section.is_empty() {
                            whole.clone()
                        } else if upper_section.contains("CONTENT-TYPE")
                            && !upper_section.contains("SUBJECT")
                            || upper_section.ends_with("MIME")
                        {
                            "Content-Type: text/plain; charset=utf-8\r\n\r\n".to_owned()
                        } else if upper_section.starts_with("HEADER") {
                            header.clone()
                        } else {
                            text.clone()
                        };
                        let (start, contents) = match partial.split_once('.') {
                            Some((start, length)) => {
                                let start = start.parse::<usize>().unwrap_or(0);
                                let end = start + length.parse::<usize>().unwrap_or(usize::MAX / 2);
                                let end = end.min(contents.len());
                                let start = start.min(end);
                                (format!("<{start}>"), contents[start..end].to_owned())
                            }
                            None => (String::new(), contents),
                        };
                        format!(
                            "BODY[{section}]{start} {{{}}}\r\n{contents}",
                            contents.len()
                        )
                    }
                    _ => continue,
                };
                fields.push(field);
            }
            reply.push_str(&format!("* {number} FETCH ({})\r\n", fields.join(" ")));
        }
        reply
    }
}

/// The next command, with its literals read in.
async fn read_command(
    read: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    write: &mut tokio::net::tcp::OwnedWriteHalf,
) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let mut command = String::new();
    loop {
        let mut line = String::new();
        if read.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        let literal = line
            .strip_suffix('}')
            .and_then(|start| start.rsplit_once('{'))
            .and_then(|(before, size)| {
                let waits = !size.ends_with('+');
                let size = size.trim_end_matches('+').parse::<usize>().ok()?;
                Some((before, size, waits))
            });
        let Some((before, size, waits)) = literal else {
            command.push_str(line);
            return Some(command);
        };
        command.push_str(before);
        if waits {
            write.write_all(b"+ go ahead\r\n").await.ok()?;
        }
        let mut bytes = vec![0; size];
        read.read_exact(&mut bytes).await.ok()?;
        command.push('"');
        command.push_str(&String::from_utf8_lossy(&bytes));
        command.push('"');
    }
}

fn unquote(word: &str) -> String {
    word.trim().trim_matches('"').replace("\\\"", "\"")
}

fn imap_day(word: &str) -> chrono::NaiveDate {
    chrono::NaiveDate::parse_from_str(&unquote(word), "%d-%b-%Y").unwrap()
}

/// Whether `value` is in an IMAP sequence set such as `1:3,7` or `4:*`.
fn in_set(set: &str, value: u32, highest: u32) -> bool {
    let number = |word: &str| {
        if word == "*" {
            highest
        } else {
            word.parse().unwrap_or(0)
        }
    };
    set.split(',').any(|part| match part.split_once(':') {
        Some((from, to)) => {
            let (from, to) = (number(from), number(to));
            (from.min(to)..=from.max(to)).contains(&value)
        }
        None => number(part) == value,
    })
}

/// The items of a FETCH, such as `UID`, `FLAGS` and `BODY.PEEK[HEADER]`.
fn fetch_items(items: &str) -> Vec<String> {
    let items = items.trim();
    let items = items
        .strip_prefix('(')
        .and_then(|inner| inner.strip_suffix(')'))
        .unwrap_or(items);
    let (mut found, mut item, mut depth) = (Vec::new(), String::new(), 0);
    for c in items.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ' ' if depth == 0 => {
                found.push(std::mem::take(&mut item));
                continue;
            }
            _ => {}
        }
        item.push(c);
    }
    found.push(item);
    found.retain(|item| !item.is_empty());
    found
}

/// A profile with its own data, and a store of passwords in a file in it,
/// never the keyring of the system.
async fn start_app(profile: &std::path::Path) -> Arc<flectar_mail_core::Core> {
    use flectar_mail_core::accounts::credentials::DevelopmentFileCredentialStore;
    Arc::new(
        flectar_mail_core::Core::start_mail_ui_with_credentials(
            flectar_mail_core::config::Paths::for_tests(profile),
            Arc::new(DevelopmentFileCredentialStore::new(
                profile.join("passwords.json"),
            )),
        )
        .await
        .unwrap(),
    )
}

/// The last run of the app: the user adds an account for each of `users`,
/// all mail syncs, and the user quits. The runtime of the run stops, so no
/// part of it is left over.
async fn last_run(
    profile: &std::path::Path,
    port: u16,
    users: &[&'static str],
    history: MailHistory,
) {
    let profile = profile.to_path_buf();
    let users = users.to_vec();
    tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let core = start_app(&profile).await;
            core.update_agent_access(|access| access.enabled = true)
                .await
                .unwrap();
            for user in users {
                add_account(&core, port, user, history).await;
            }
            core.start_accounts_now().await;
            for account in core.list_accounts().await.unwrap() {
                assert!(
                    synced(&core, account.id).await,
                    "the last run synced {}",
                    account.email
                );
            }
        });
        runtime.shutdown_timeout(Duration::from_secs(5));
    })
    .await
    .unwrap();
}

/// The user adds an account for `user` on the server, with `history`.
async fn add_account(
    core: &flectar_mail_core::Core,
    port: u16,
    user: &str,
    history: MailHistory,
) -> i64 {
    let account = core
        .add_account_password(flectar_mail_core::models::AddPasswordAccountArgs {
            smtp_password: None,
            connection: flectar_mail_core::models::MailConnectionSettings::new(
                flectar_mail_core::models::ConnectionSecurity::None,
                flectar_mail_core::models::ConnectionSecurity::None,
            ),
            email: format!("{user}@coverage.example"),
            display_name: None,
            username: user.into(),
            password: "fixture-secret".into(),
            mail_protocol: flectar_mail_core::models::MailProtocol::Imap,
            jmap_url: String::new(),
            ews_url: String::new(),
            incoming_host: "127.0.0.1".into(),
            incoming_port: port,
            smtp_host: String::new(),
            smtp_port: 0,
        })
        .await
        .unwrap();
    core.set_account_mail_history(account.id, history)
        .await
        .unwrap();
    account.id
}

/// Whether the account has its folders, two or more, and is up to date within
/// 30 s.
async fn synced(core: &flectar_mail_core::Core, account_id: i64) -> bool {
    use flectar_mail_core::agents::sync::AgentSyncState;
    for _ in 0..300 {
        let folders = core.list_folders(Some(account_id)).await.unwrap();
        let ids = folders.iter().map(|folder| folder.id).collect::<Vec<_>>();
        let inbox = folders.iter().find(|folder| folder.path == "INBOX");
        if let Some(inbox) = inbox
            && ids.len() >= 2
            && core.agent_sync(account_id, ids).await.unwrap().state == AgentSyncState::UpToDate
            && core
                .server_only_unread(vec![inbox.id])
                .await
                .unwrap()
                .is_some()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// The id of a folder of the account.
async fn folder_id(core: &flectar_mail_core::Core, account_id: i64, path: &str) -> i64 {
    core.list_folders(Some(account_id))
        .await
        .unwrap()
        .iter()
        .find(|folder| folder.path == path)
        .unwrap()
        .id
}

fn subjects(answer: &Value) -> Vec<String> {
    answer["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["subject"].as_str().unwrap().to_owned())
        .collect()
}

fn text(answer: &Value) -> &str {
    answer["text"].as_str().unwrap()
}

/// A time of an answer, in milliseconds since the epoch.
fn millis(time: &Value) -> i64 {
    chrono::DateTime::parse_from_rfc3339(time.as_str().unwrap())
        .unwrap()
        .timestamp_millis()
}
