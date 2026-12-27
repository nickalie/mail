//! The coverage that agents read while a real sync runs against a local IMAP
//! server with fictional mail (flectar/mail#1025). The app starts, quits and
//! starts again on one profile, as it does for a user.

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
    commands: Vec<String>,
    /// The connections, in the order that they came.
    connections: Vec<Connection>,
    /// Each search for older mail, a UID range such as `1002:1501`, with
    /// its connection and folder.
    older_mail_searches: Vec<(usize, String, String)>,
}

/// One connection to the server.
struct Connection {
    /// The user that signed in on it.
    user: Option<String>,
    open: bool,
}

/// Marks its connection as closed when the server stops to serve it.
struct Closed {
    mail: Arc<Mutex<ServerMail>>,
    connection: usize,
}

impl Drop for Closed {
    fn drop(&mut self) {
        if let Ok(mut mail) = self.mail.lock() {
            mail.connections[self.connection].open = false;
        }
    }
}

/// A search for older mail of the Archive that the server holds back.
#[derive(Clone, Copy, PartialEq)]
enum HeldSearch {
    None,
    /// The server holds the first search whose range has this UID.
    Armed(u32),
    /// The search of this connection waits.
    Waits(usize),
    Released,
}

/// A local IMAP server, without encryption, as far as the sync of Flectar
/// Mail uses one.
#[derive(Clone)]
struct ImapServer {
    port: u16,
    mail: Arc<Mutex<ServerMail>>,
    /// While true, the server does not answer when the Inbox is opened.
    held: tokio::sync::watch::Sender<bool>,
    /// How many times the Inbox was opened.
    inbox_opened: tokio::sync::watch::Sender<u32>,
    held_search: tokio::sync::watch::Sender<HeldSearch>,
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
                commands: Vec::new(),
                connections: Vec::new(),
                older_mail_searches: Vec::new(),
            })),
            held: tokio::sync::watch::Sender::new(false),
            inbox_opened: tokio::sync::watch::Sender::new(0),
            held_search: tokio::sync::watch::Sender::new(HeldSearch::None),
        };
        let serving = server.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serving.clone().serve(stream));
            }
        });
        server
    }

    fn receive(&self, folder: &str, subject: &'static str) {
        let mut mail = self.mail.lock().unwrap();
        let folder = mail.folders.iter_mut().find(|f| f.name == folder).unwrap();
        let uid = folder.next_uid();
        folder
            .messages
            .push(ServerMessage::new(uid, subject, 0, false));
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

    /// Holds back the first search for older mail of the Archive whose UID
    /// range has `uid`, until [`ImapServer::release_search`].
    fn hold_search(&self, uid: u32) {
        self.held_search.send_replace(HeldSearch::Armed(uid));
    }

    /// The connection whose search waits, once one waits.
    async fn held_search(&self) -> usize {
        let mut held = self.held_search.subscribe();
        let waits = tokio::time::timeout(
            Duration::from_secs(20),
            held.wait_for(|held| matches!(held, HeldSearch::Waits(_))),
        )
        .await
        .unwrap_or_else(|_| {
            panic!(
                "no search for older mail came; the server got:\n{}",
                self.commands()
            )
        })
        .unwrap();
        match *waits {
            HeldSearch::Waits(connection) => connection,
            _ => unreachable!(),
        }
    }

    fn release_search(&self) {
        self.held_search.send_replace(HeldSearch::Released);
    }

    /// The connections that searched for older mail of `folder`, each once,
    /// in the order of their first search.
    fn older_mail_connections(&self, folder: &str) -> Vec<usize> {
        let mut connections = Vec::new();
        for (connection, searched, _) in &self.mail.lock().unwrap().older_mail_searches {
            if searched == folder && !connections.contains(connection) {
                connections.push(*connection);
            }
        }
        connections
    }

    /// How many connections `user` signed in on.
    fn sign_ins(&self, user: &str) -> usize {
        let mail = self.mail.lock().unwrap();
        mail.connections
            .iter()
            .filter(|c| c.user.as_deref() == Some(user))
            .count()
    }

    /// How many connections of `user` are open.
    fn open_connections(&self, user: &str) -> usize {
        let mail = self.mail.lock().unwrap();
        mail.connections
            .iter()
            .filter(|c| c.open && c.user.as_deref() == Some(user))
            .count()
    }

    /// Waits while the search is held back, if it is the search for older
    /// mail that [`ImapServer::hold_search`] names.
    async fn wait_if_held(&self, connection: usize, selected: Option<&str>, criteria: &str) {
        let range = criteria.split_whitespace().nth(1).unwrap_or_default();
        let older_mail = criteria.to_ascii_uppercase().starts_with("UID ")
            && range.contains(':')
            && !range.contains('*');
        if !older_mail {
            return;
        }
        if let Some(folder) = selected {
            self.mail.lock().unwrap().older_mail_searches.push((
                connection,
                folder.to_owned(),
                range.to_owned(),
            ));
        }
        let HeldSearch::Armed(uid) = *self.held_search.borrow() else {
            return;
        };
        if selected != Some("Archive") || !in_set(range, uid, u32::MAX) {
            return;
        }
        self.held_search.send_replace(HeldSearch::Waits(connection));
        let mut held = self.held_search.subscribe();
        let _ = held.wait_for(|held| *held == HeldSearch::Released).await;
    }

    fn refuse(&self, user: &'static str, code: &'static str) {
        self.mail.lock().unwrap().refused.push((user, code));
    }

    fn hold(&self) {
        self.held.send_replace(true);
    }

    fn release(&self) {
        self.held.send_replace(false);
    }

    fn commands(&self) -> String {
        self.mail.lock().unwrap().commands.join("\n")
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
        let connection = {
            let mut mail = self.mail.lock().unwrap();
            mail.connections.push(Connection {
                user: None,
                open: true,
            });
            mail.connections.len() - 1
        };
        let _closed = Closed {
            mail: Arc::clone(&self.mail),
            connection,
        };
        let mut selected = None::<String>;
        loop {
            let Some(command) = read_command(&mut read, &mut write).await else {
                return;
            };
            self.mail.lock().unwrap().commands.push(command.clone());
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
                        None => {
                            self.mail.lock().unwrap().connections[connection].user = Some(user);
                            ok
                        }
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
                    if name.eq_ignore_ascii_case("INBOX") {
                        self.inbox_opened.send_modify(|count| *count += 1);
                        let mut held = self.held.subscribe();
                        let _ = held.wait_for(|held| !held).await;
                    }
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
                        "SEARCH" => {
                            self.wait_if_held(connection, selected.as_deref(), arguments)
                                .await;
                            self.search(selected.as_deref(), arguments, true) + &ok
                        }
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
    for _ in 0..300 {
        let folders = core
            .list_folders(Some(account_id))
            .await
            .unwrap()
            .iter()
            .map(|folder| folder.id)
            .collect::<Vec<_>>();
        let coverage = core
            .agent_mail_coverage(account_id, folders.clone(), folders.clone())
            .await
            .unwrap();
        if folders.len() >= 2
            && coverage.state == flectar_mail_core::agent_coverage::CoverageState::UpToDate
            && matches!(coverage.inbox_server_only_unread, Some(Some(_)))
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

/// What an agent reads when it asks for the unread mail of the Inbox, as
/// a list of the folder and as a search in it. Call it only while the sync
/// does not change the mail.
async fn unread_inbox(host: &mut ConnectedHost, inbox: i64) -> (Value, Value) {
    let listed = host
        .call(
            "list_messages",
            json!({ "folder_id": inbox, "unread_only": true }),
        )
        .await
        .unwrap();
    let found = host
        .call(
            "search_messages",
            json!({ "query": "is:unread", "folder_id": inbox }),
        )
        .await
        .unwrap();
    assert_eq!(listed["coverage"], found["coverage"]);
    assert_eq!(subjects(&listed), subjects(&found));
    (listed, found)
}

/// A time of an answer, in milliseconds since the epoch.
fn millis(time: &Value) -> i64 {
    chrono::DateTime::parse_from_rfc3339(time.as_str().unwrap())
        .unwrap()
        .timestamp_millis()
}

/// The words that tell the agent that the list can be complete, or that a
/// count is 0.
fn says_nothing_is_missing(text: &str) -> bool {
    text.contains("Coverage: up to date") || text.contains("only on the server: 0")
}

/// The example of flectar/mail#1025: the app starts, and an agent asks for
/// the unread mail of the Inbox before the first check is complete.
#[tokio::test(flavor = "multi_thread")]
async fn agents_hear_that_mail_is_missing_until_the_first_check_after_a_start() {
    let server = ImapServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    last_run(
        profile.path(),
        server.port,
        &["reader"],
        MailHistory::OneMonth,
    )
    .await;
    // While the app was closed, new mail came, and the server is slow now.
    server.receive("INBOX", "Contract");
    server.hold();

    let core = start_app(profile.path()).await;
    let mut host = ConnectedHost::connect(Arc::clone(&core), profile.path()).await;
    let account_id = host.account_id;
    let inbox = folder_id(&core, account_id, "INBOX").await;
    let stored = core.list_accounts().await.unwrap()[0].clone();
    assert_eq!(stored.sync_state, "idle", "the state of the last run");
    let last_run_at = stored.caught_up_at.unwrap();

    // First before the app checks the server, then while the check runs.
    for checking in [false, true] {
        if checking {
            core.start_accounts_now().await;
            let mut opened = server.inbox_opened.subscribe();
            tokio::time::timeout(Duration::from_secs(20), opened.wait_for(|n| *n > 0))
                .await
                .expect("the check opens the Inbox")
                .unwrap();
        }
        let (listed, found) = unread_inbox(&mut host, inbox).await;
        assert_eq!(subjects(&listed), ["Lunch"], "{checking}");
        assert_eq!(subjects(&found), ["Lunch"], "{checking}");
        let coverage = &listed["coverage"][0];
        assert_eq!(coverage["account_id"], account_id);
        assert_eq!(coverage["state"], "syncing", "{checking}: {listed}");
        assert_eq!(coverage["reason"], Value::Null);
        // The answer gives the time to the second.
        assert_eq!(
            millis(&coverage["last_up_to_date"]),
            last_run_at / 1000 * 1000
        );
        // Never a count of 0 while it is not known.
        assert_eq!(coverage["inbox_unread_only_on_server"], Value::Null);
        for answer in [&listed, &found] {
            let text = text(answer);
            assert!(
                text.contains("Coverage: still syncing, so mail can be missing."),
                "{text}"
            );
            assert!(
                text.contains("Unread Inbox messages only on the server: unknown."),
                "{text}"
            );
            assert!(!says_nothing_is_missing(text), "{text}");
        }
        let accounts = host.call("list_accounts", json!({})).await.unwrap();
        assert_eq!(accounts["coverage"][0]["state"], "syncing");
        assert!(!says_nothing_is_missing(text(&accounts)), "{accounts}");
    }

    // The check ends.
    server.release();
    let unread = json!({ "folder_id": inbox, "unread_only": true });
    let mut up_to_date = false;
    for _ in 0..300 {
        let listed = host.call("list_messages", unread.clone()).await.unwrap();
        let state = &listed["coverage"][0]["state"];
        if state == "up_to_date" {
            // Never up to date without the new mail.
            assert_eq!(subjects(&listed), ["Contract", "Lunch"]);
            up_to_date = true;
            break;
        }
        assert_eq!(state, "syncing", "{listed}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        up_to_date,
        "the check did not end; the server got:\n{}",
        server.commands()
    );
    let (listed, found) = unread_inbox(&mut host, inbox).await;
    assert_eq!(subjects(&listed), ["Contract", "Lunch"]);
    let coverage = &listed["coverage"][0];
    let last = coverage["last_up_to_date"].as_str().unwrap();
    let checked_at = core.list_accounts().await.unwrap()[0].caught_up_at.unwrap();
    assert!(checked_at > last_run_at);
    assert_eq!(
        millis(&coverage["last_up_to_date"]),
        checked_at / 1000 * 1000
    );
    let from = MailHistory::OneMonth
        .cutoff_date_at(flectar_mail_core::models::now_ms())
        .unwrap()
        .to_string();
    // The server has 3 unread messages in the Inbox: "Old invoice" is older
    // than the mail history, so it is only there.
    assert_eq!(
        *coverage,
        json!({
            "account_id": account_id, "state": "up_to_date", "last_up_to_date": last,
            "history_from": from, "inbox_unread_only_on_server": 1,
        })
    );
    for answer in [&listed, &found] {
        assert!(
            text(answer).ends_with(&format!(
                "Coverage: up to date at {last}. Mail before {from} can be missing. \
                 Unread Inbox messages only on the server: 1."
            )),
            "{}",
            text(answer)
        );
    }
    let accounts = host.call("list_accounts", json!({})).await.unwrap();
    assert_eq!(accounts["coverage"], json!([coverage]));
}

/// Four accounts on one server. After a start, the server takes one, wants
/// a new sign-in for one, and cannot serve one now. The user hides the last
/// account and the Archive of the first from agents.
#[tokio::test(flavor = "multi_thread")]
async fn agents_see_the_coverage_of_each_account_that_they_can_read() {
    let server = ImapServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    last_run(
        profile.path(),
        server.port,
        &["reader", "team", "desk", "private"],
        MailHistory::All,
    )
    .await;
    server.refuse("team", "AUTHENTICATIONFAILED");
    server.refuse("desk", "UNAVAILABLE");
    server.refuse("private", "UNAVAILABLE");

    let core = start_app(profile.path()).await;
    let accounts = core.list_accounts().await.unwrap();
    let id = |user: &str| {
        accounts
            .iter()
            .find(|account| account.email == format!("{user}@coverage.example"))
            .unwrap()
            .id
    };
    let (reader, team, desk, private) = (id("reader"), id("team"), id("desk"), id("private"));
    let archive = folder_id(&core, reader, "Archive").await;
    let inbox = folder_id(&core, reader, "INBOX").await;
    // This device does not sync the Archive, and agents cannot see it.
    core.set_folder_synced(archive, false).await.unwrap();
    core.update_agent_access(move |access| {
        access.hidden_accounts = [private].into();
        access.hidden_folders = [archive].into();
    })
    .await
    .unwrap();
    let mut host = ConnectedHost::connect(Arc::clone(&core), profile.path()).await;
    core.start_accounts_now().await;

    // The agent waits until no account still syncs.
    let mut settled = None;
    for _ in 0..300 {
        let answer = host.call("list_accounts", json!({})).await.unwrap();
        if answer["coverage"]
            .as_array()
            .unwrap()
            .iter()
            .all(|coverage| coverage["state"] != "syncing")
        {
            settled = Some(answer);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let answer = settled.unwrap_or_else(|| {
        panic!(
            "the accounts still sync; the server got:\n{}",
            server.commands()
        )
    });
    let states = core.list_accounts().await.unwrap();
    let state = |account_id: i64| {
        states
            .iter()
            .find(|account| account.id == account_id)
            .unwrap()
            .clone()
    };
    assert_eq!(state(team).sync_state, "needs_reauth");
    assert_eq!(state(desk).sync_state, "offline");
    // The server's words are in the store, for the user.
    assert!(
        state(desk)
            .sync_error
            .is_some_and(|error| error.contains(SERVER_WORDS))
    );

    let ids = answer["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|account| account["id"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, [reader, team, desk]);
    let coverage = answer["coverage"].as_array().unwrap();
    let of = |account_id: i64| {
        coverage
            .iter()
            .find(|coverage| coverage["account_id"] == account_id)
            .unwrap()
    };
    assert_eq!(coverage.len(), 3, "{answer}");
    assert_eq!(of(reader)["state"], "up_to_date", "{answer}");
    assert_eq!(of(reader)["inbox_unread_only_on_server"], 0);
    for (account_id, reason) in [(team, "sign_in_needed"), (desk, "check_failed")] {
        let coverage = of(account_id);
        assert_eq!(coverage["state"], "unknown", "{answer}");
        assert_eq!(coverage["reason"], reason);
        assert!(coverage["last_up_to_date"].is_string());
        assert_eq!(coverage["inbox_unread_only_on_server"], Value::Null);
    }
    let text = text(&answer);
    for line in [
        format!("Coverage of account {reader}: up to date at "),
        format!(
            "Coverage of account {team}: unknown, so mail can be missing. \
             The user must sign in again in Flectar Mail. Last up to date at "
        ),
        format!(
            "Coverage of account {desk}: unknown, so mail can be missing. \
             The last check for mail failed. Last up to date at "
        ),
    ] {
        assert!(text.contains(&line), "{text}");
    }
    assert!(!text.contains(&format!("account {private}")), "{text}");
    assert!(!answer.to_string().contains("QA-7731"), "{answer}");

    // A search of all mail has the same coverage, and no mail or coverage
    // of what is hidden.
    let found = host
        .call("search_messages", json!({ "query": "is:unread" }))
        .await
        .unwrap();
    assert_eq!(found["coverage"], answer["coverage"]);
    assert!(!found.to_string().contains("QA-7731"), "{found}");
    let mut subjects = subjects(&found);
    subjects.sort();
    // The Archive of the first account is hidden, those of the others are
    // not.
    assert_eq!(
        subjects,
        [
            "Filed report",
            "Filed report",
            "Lunch",
            "Lunch",
            "Lunch",
            "Old invoice",
            "Old invoice",
            "Old invoice",
        ]
    );

    // Only one account, or only its Inbox, gives only its coverage.
    let only = host
        .call(
            "search_messages",
            json!({ "query": "is:unread", "account_id": team }),
        )
        .await
        .unwrap();
    assert_eq!(only["coverage"], json!([of(team)]));
    let (listed, _) = unread_inbox(&mut host, inbox).await;
    assert_eq!(listed["coverage"], json!([of(reader)]));

    // The hidden Archive and the hidden account give no answer and no
    // coverage.
    let private_inbox = folder_id(&core, private, "INBOX").await;
    for (tool, arguments) in [
        ("list_messages", json!({ "folder_id": archive })),
        (
            "search_messages",
            json!({ "query": "report", "folder_id": archive }),
        ),
        ("list_messages", json!({ "folder_id": private_inbox })),
        (
            "search_messages",
            json!({ "query": "Lunch", "account_id": private }),
        ),
    ] {
        let refused = host.call(tool, arguments.clone()).await.unwrap_err();
        assert!(
            !refused.contains("Coverage"),
            "{tool} {arguments}: {refused}"
        );
    }

    // A folder that agents can see and this device does not sync makes the
    // coverage unknown. Hidden, it changes nothing.
    core.update_agent_access(|access| access.hidden_folders.clear())
        .await
        .unwrap();
    let shown = host.call("list_accounts", json!({})).await.unwrap();
    let reader_coverage = shown["coverage"]
        .as_array()
        .unwrap()
        .iter()
        .find(|coverage| coverage["account_id"] == reader)
        .unwrap()
        .clone();
    assert_eq!(reader_coverage["state"], "unknown");
    assert_eq!(reader_coverage["reason"], "folder_not_synced");
}

/// The subjects of the folder that an agent reads, and the coverage of its
/// account, once it is up to date and has `expected`. Waits 20 s at most:
/// the history worker otherwise starts its next step only after 60 s.
async fn folder_when_up_to_date(
    host: &mut ConnectedHost,
    server: &ImapServer,
    folder: i64,
    expected: &[&str],
) -> Vec<String> {
    let mut last = Value::Null;
    // Agents can make only a limited number of requests in a minute.
    for _ in 0..40 {
        let listed = host
            .call("list_messages", json!({ "folder_id": folder }))
            .await
            .unwrap();
        let mut found = subjects(&listed);
        found.sort();
        if listed["coverage"][0]["state"] == "up_to_date" && found == expected {
            return found;
        }
        last = listed;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!(
        "the folder is not complete after 20 s: {last}; the server got:\n{}",
        server.commands()
    );
}

/// The user quits while the older mail of the Archive downloads. After a new
/// start, nothing changed on the server, so the check does not open the
/// Archive, but its older mail continues to download at once.
#[tokio::test(flavor = "multi_thread")]
async fn older_mail_of_a_folder_without_new_mail_downloads_at_once_after_a_start() {
    let server = ImapServer::start().await;
    // Older mail in 2 steps of 500 UIDs.
    server.replace(
        "Archive",
        vec![
            ServerMessage::new(1, "Old minutes", 800, true),
            ServerMessage::new(600, "Filed report", 3, false),
        ],
    );
    // The download of the Archive stops at its last step, and the user quits.
    server.hold_search(1);
    let profile = tempfile::tempdir().unwrap();
    {
        let (profile, server) = (profile.path().to_path_buf(), server.clone());
        tokio::task::spawn_blocking(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let core = start_app(&profile).await;
                core.update_agent_access(|access| access.enabled = true)
                    .await
                    .unwrap();
                add_account(&core, server.port, "reader", MailHistory::All).await;
                core.start_accounts_now().await;
                server.held_search().await;
            });
            runtime.shutdown_timeout(Duration::from_secs(5));
        })
        .await
        .unwrap();
    }
    server.release_search();

    let core = start_app(profile.path()).await;
    let mut host = ConnectedHost::connect(Arc::clone(&core), profile.path()).await;
    let archive = folder_id(&core, host.account_id, "Archive").await;
    let inbox = folder_id(&core, host.account_id, "INBOX").await;
    let listed = host
        .call("list_messages", json!({ "folder_id": archive }))
        .await
        .unwrap();
    assert_eq!(subjects(&listed), ["Filed report"]);
    assert_eq!(listed["coverage"][0]["state"], "syncing", "{listed}");

    core.start_accounts_now().await;
    assert_eq!(
        folder_when_up_to_date(
            &mut host,
            &server,
            archive,
            &["Filed report", "Old minutes"]
        )
        .await,
        ["Filed report", "Old minutes"]
    );
    assert_eq!(
        folder_when_up_to_date(
            &mut host,
            &server,
            inbox,
            &["Lunch", "Old invoice", "Plans"]
        )
        .await,
        ["Lunch", "Old invoice", "Plans"]
    );
}

/// The user adds an account before the start of the app completes. The start
/// does not give it a second worker: its one worker downloads all its older
/// mail, on the one connection that started the download.
#[tokio::test(flavor = "multi_thread")]
async fn the_start_keeps_the_older_mail_download_of_an_account_added_before_it() {
    let server = ImapServer::start().await;
    // Older mail in 5 steps of 500 UIDs.
    server.replace(
        "Archive",
        vec![
            ServerMessage::new(1, "Minutes 1", 900, true),
            ServerMessage::new(501, "Minutes 2", 880, true),
            ServerMessage::new(1001, "Minutes 3", 860, true),
            ServerMessage::new(1501, "Minutes 4", 840, true),
            ServerMessage::new(2001, "Minutes 5", 820, true),
        ],
    );
    // The download stops at its second step until the start completes.
    server.hold_search(1501);
    let profile = tempfile::tempdir().unwrap();
    let core = start_app(profile.path()).await;
    core.update_agent_access(|access| access.enabled = true)
        .await
        .unwrap();
    let account_id = add_account(&core, server.port, "early", MailHistory::All).await;
    let downloads = server.held_search().await;

    core.start_accounts_now().await;
    server.release_search();
    let mut host = ConnectedHost::connect(Arc::clone(&core), profile.path()).await;
    assert_eq!(host.account_id, account_id);
    let archive = folder_id(&core, account_id, "Archive").await;
    let all = [
        "Minutes 1",
        "Minutes 2",
        "Minutes 3",
        "Minutes 4",
        "Minutes 5",
    ];
    assert_eq!(
        folder_when_up_to_date(&mut host, &server, archive, &all).await,
        all
    );
    // A second worker would stop the download of the first one, and do the
    // rest on a connection of its own.
    assert_eq!(
        server.older_mail_connections("Archive"),
        [downloads],
        "{}",
        server.commands()
    );
}

/// The workers follow the accounts after the start: an account that the user
/// adds gets its mail, and a removed account stops its worker and closes its
/// connections, while the other accounts continue.
#[tokio::test(flavor = "multi_thread")]
async fn accounts_added_after_the_start_sync_and_a_removed_account_stops() {
    let server = ImapServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let core = start_app(profile.path()).await;
    core.update_agent_access(|access| access.enabled = true)
        .await
        .unwrap();
    core.start_accounts_now().await;

    let stays = add_account(&core, server.port, "stays", MailHistory::OneMonth).await;
    let goes = add_account(&core, server.port, "goes", MailHistory::OneMonth).await;
    for account_id in [stays, goes] {
        assert!(
            synced(&core, account_id).await,
            "account {account_id} did not sync; the server got:\n{}",
            server.commands()
        );
    }
    assert!(server.open_connections("goes") > 0);

    core.remove_account(goes).await.unwrap();
    let mut closed = false;
    for _ in 0..200 {
        if server.open_connections("goes") == 0 {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(closed, "the removed account keeps its connections open");
    let sign_ins = server.sign_ins("goes");

    // New mail comes, and the user checks for mail.
    server.receive("INBOX", "Contract");
    core.sync_accounts(None).await.unwrap();
    let mut host = ConnectedHost::connect(Arc::clone(&core), profile.path()).await;
    assert_eq!(host.account_id, stays);
    let inbox = folder_id(&core, stays, "INBOX").await;
    assert_eq!(
        folder_when_up_to_date(&mut host, &server, inbox, &["Contract", "Lunch", "Plans"]).await,
        ["Contract", "Lunch", "Plans"]
    );
    assert_eq!(server.sign_ins("goes"), sign_ins, "{}", server.commands());
    assert_eq!(server.open_connections("goes"), 0);
}
