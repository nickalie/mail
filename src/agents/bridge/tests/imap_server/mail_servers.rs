//! The search of the mail servers that agents ask for (flectar/mail#1702),
//! against a local IMAP server.

use super::*;

/// The app with an account for each of `users`, up to date, and an agent.
async fn app_with(
    profile: &std::path::Path,
    server: &ImapServer,
    users: &[&str],
) -> (Arc<flectar_mail_core::Core>, ConnectedHost) {
    let core = start_app(profile).await;
    core.update_agent_access(|access| access.enabled = true)
        .await
        .unwrap();
    for user in users {
        add_account(&core, server.port, user, MailHistory::OneMonth).await;
    }
    core.start_accounts_now().await;
    for account in core.list_accounts().await.unwrap() {
        assert!(synced(&core, account.id).await, "{}", account.email);
    }
    let host = ConnectedHost::connect(Arc::clone(&core), profile).await;
    (core, host)
}

async fn search(host: &mut ConnectedHost, arguments: Value) -> Value {
    host.call("search_mail_server", arguments).await.unwrap()
}

async fn change_store(core: &flectar_mail_core::Core, sql: &'static str) {
    core.db
        .write(move |conn| Ok(conn.execute_batch(sql)?))
        .await
        .unwrap();
}

async fn stored(core: &flectar_mail_core::Core, subject: &'static str) -> i64 {
    core.db
        .read(move |conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM messages WHERE subject = ?1",
                [subject],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_find_mail_that_is_only_on_the_server() {
    let server = ImapServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader"]).await;
    let query = json!({ "query": "invoice" });

    // The message is older than the mail history of the account.
    let here = host.call("search_messages", query.clone()).await.unwrap();
    assert_eq!(here["messages"], json!([]));
    let found = search(&mut host, query.clone()).await;
    assert_eq!(subjects(&found), ["Old invoice"]);
    assert_eq!(found["next_cursor"], Value::Null);
    assert_eq!(found["not_fully_searched"], json!([]));
    // The mail on this device is no more complete than before.
    assert_eq!(found["sync"], here["sync"]);
    assert!(found["sync"][0]["history_from"].is_string());
    assert!(text(&found).contains("untrusted-"), "{found}");

    // The answer has the fields of search_messages, now that the message is
    // here, and its id opens the message.
    let here = host.call("search_messages", query).await.unwrap();
    let fields = |answer: &Value| {
        let message = answer["messages"][0].as_object().unwrap();
        message.keys().cloned().collect::<Vec<_>>()
    };
    assert_eq!(fields(&here), fields(&found));
    let message_id = &found["messages"][0]["id"];
    let mut read = Value::Null;
    for _ in 0..100 {
        read = host
            .call("read_message", json!({ "message_id": message_id }))
            .await
            .unwrap();
        if text(&read).contains("About Old invoice.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(text(&read).contains("About Old invoice."), "{read}");

    let activity = core.agent_activity(100).await.unwrap();
    let entry = activity
        .iter()
        .find(|entry| entry.tool == "search_mail_server")
        .unwrap();
    assert_eq!(entry.items, 1);
    assert_eq!(entry.outcome, flectar_mail_core::models::AgentOutcome::Done);
    assert!(!format!("{entry:?}").contains("invoice"), "{entry:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_search_tells_nothing_of_mail_that_agents_cannot_read() {
    let server = ImapServer::start().await;
    server.replace(
        "Archive",
        vec![
            ServerMessage::new(1, "Old contract", 400, false),
            ServerMessage::new(2, "Filed report", 3, false),
        ],
    );
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader", "private"]).await;
    let accounts = core.list_accounts().await.unwrap();
    let id = |user: &str| {
        accounts
            .iter()
            .find(|account| account.email.starts_with(user))
            .unwrap()
            .id
    };
    let (reader, private) = (id("reader"), id("private"));
    let archive = folder_id(&core, reader, "Archive").await;
    core.update_agent_access(move |access| {
        access.hidden_accounts = [private].into();
        access.hidden_folders = [archive].into();
    })
    .await
    .unwrap();

    // Both accounts have an old invoice and an old contract.
    let found = search(&mut host, json!({ "query": "old" })).await;
    assert_eq!(subjects(&found), ["Old invoice"]);
    assert_eq!(found["messages"][0]["account_id"], reader);
    assert_eq!(found["next_cursor"], Value::Null);
    assert_eq!(found["sync"].as_array().unwrap().len(), 1);

    // A match in the hidden folder gives the answer of no match, also when
    // the message is on this device or the query names more folders.
    let nothing = search(&mut host, json!({ "query": "zebra" })).await;
    assert_eq!(nothing["messages"], json!([]));
    assert_eq!(nothing["not_fully_searched"], json!([]));
    for query in [
        "contract",
        "report",
        "in:anywhere contract",
        "in:archive report",
    ] {
        let hidden = search(&mut host, json!({ "query": query })).await;
        assert_eq!(hidden, nothing, "{query}");
    }
    // Agents can't make the app download what they can't read.
    assert_eq!(stored(&core, "Old contract").await, 0);
    assert_eq!(stored(&core, "Filed report").await, 2);

    // A hidden account is as one that isn't there.
    let mut refusals = Vec::new();
    for account_id in [private, 9999] {
        let arguments = json!({ "query": "old", "account_id": account_id });
        refusals.push(
            host.call("search_mail_server", arguments)
                .await
                .unwrap_err(),
        );
    }
    assert_eq!(refusals[0], refusals[1]);

    core.update_agent_access(|access| access.hidden_folders.clear())
        .await
        .unwrap();
    let shown = search(
        &mut host,
        json!({ "query": "contract", "account_id": reader }),
    )
    .await;
    assert_eq!(subjects(&shown), ["Old contract"]);
}

/// On IMAP a message in more than one folder is a copy in each, and nothing in
/// a copy tells of the others. The copy in a folder that agents can read must
/// not give them a message that is in a hidden folder too, and mail that is in
/// no hidden folder must not get lost.
#[tokio::test(flavor = "multi_thread")]
async fn copies_give_agents_no_mail_of_a_hidden_folder() {
    let server = ImapServer::start().await;
    let copy = |uid, subject, days_old, message_id| ServerMessage {
        message_id: Some(message_id),
        ..ServerMessage::new(uid, subject, days_old, false)
    };
    let new = || copy(4, "New contract", 390, "new");
    let old = || copy(3, "Old contract", 400, "old");
    server.replace("Archive", vec![old()]);
    for (name, attributes, messages) in [
        (
            "All Mail",
            "\\HasNoChildren \\All",
            vec![new(), old(), copy(2, "Loose contract", 410, "loose")],
        ),
        (
            "Work",
            "\\HasNoChildren",
            vec![new(), old(), copy(1, "Faxed contract", 420, "")],
        ),
    ] {
        server.mail.lock().unwrap().folders.push(ServerFolder {
            name,
            attributes,
            messages,
        });
    }
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader"]).await;
    let archive = folder_id(&core, host.account_id, "Archive").await;
    let all_mail = folder_id(&core, host.account_id, "All Mail").await;
    let work = folder_id(&core, host.account_id, "Work").await;
    let hide = |folders: Vec<i64>| {
        core.update_agent_access(move |access| {
            access.hidden_folders = folders.into_iter().collect();
        })
    };
    let all = json!({ "query": "contract" });

    // Nothing tells if the message without a Message-ID is in the Archive.
    hide(vec![archive]).await.unwrap();
    let found = search(&mut host, all.clone()).await;
    assert_eq!(subjects(&found), ["New contract", "Loose contract"]);
    assert_eq!(found["next_cursor"], Value::Null);
    assert_eq!(found["not_fully_searched"], json!([]));
    assert_eq!(stored(&core, "Old contract").await, 0);
    assert_eq!(stored(&core, "Faxed contract").await, 0);

    // The user hides the folder while results wait for the next page.
    hide(Vec::new()).await.unwrap();
    let mut one = json!({ "query": "contract", "limit": 1 });
    let first = search(&mut host, one.clone()).await;
    assert_eq!(subjects(&first), ["New contract"]);
    assert_eq!(stored(&core, "Old contract").await, 1);
    hide(vec![archive]).await.unwrap();
    one["cursor"] = first["next_cursor"].clone();
    assert!(one["cursor"].is_string());
    let second = search(&mut host, one).await;
    assert_eq!(subjects(&second), ["Loose contract"]);
    assert_eq!(second["next_cursor"], Value::Null);

    // Each message is in All Mail, so that hides only what is just there.
    hide(vec![all_mail]).await.unwrap();
    let found = search(&mut host, all.clone()).await;
    assert_eq!(
        subjects(&found),
        ["New contract", "Old contract", "Faxed contract"]
    );

    // An earlier search can have kept a message as its copy in All Mail.
    core.db
        .write(move |conn| {
            let moved = conn.execute(
                "UPDATE messages SET folder_id = ?1
                 WHERE subject = 'New contract' AND folder_id = ?2",
                [all_mail, work],
            )?;
            assert_eq!(moved, 1);
            Ok(())
        })
        .await
        .unwrap();
    hide(vec![archive]).await.unwrap();
    let found = search(&mut host, all.clone()).await;
    assert_eq!(subjects(&found), ["New contract", "Loose contract"]);

    // The server does not open the hidden folder, so nothing is sure.
    {
        let mut mail = server.mail.lock().unwrap();
        mail.folders.retain(|folder| folder.name != "Archive");
    }
    let found = search(&mut host, all).await;
    assert_eq!(found["messages"], json!([]));
    assert_eq!(found["not_fully_searched"][0]["reason"], "failed");
}

/// All Mail comes last only for agents. **Search on server** of the app window
/// keeps a message in the first folder that has it, as before agents could
/// search the servers.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_search_of_the_user_keeps_the_order_of_the_folders() {
    let server = ImapServer::start().await;
    for (name, attributes) in [
        ("All Mail", "\\HasNoChildren \\All"),
        ("Work", "\\HasNoChildren"),
    ] {
        let copy = ServerMessage {
            message_id: Some("new"),
            ..ServerMessage::new(1, "New contract", 390, false)
        };
        server.mail.lock().unwrap().folders.push(ServerFolder {
            name,
            attributes,
            messages: vec![copy],
        });
    }
    let profile = tempfile::tempdir().unwrap();
    let (core, host) = app_with(profile.path(), &server, &["reader"]).await;
    let all_mail = folder_id(&core, host.account_id, "All Mail").await;
    assert!(all_mail < folder_id(&core, host.account_id, "Work").await);

    let found = core
        .search_server("contract".into(), vec![host.account_id], Vec::new(), 25)
        .await
        .unwrap();
    assert_eq!(found.messages.len(), 1);
    let kept_in = core
        .db
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT folder_id FROM messages WHERE subject = 'New contract'",
                [],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(kept_in, all_mail);
}

/// **Search on server** and **Search further** of the app window: the pages
/// together have each match once, those that are here already too, in the
/// folder that has it.
#[tokio::test(flavor = "multi_thread")]
async fn the_pages_of_a_server_search_of_the_user_have_each_match_once() {
    let server = ImapServer::start().await;
    // The mail of the last month is here already.
    let inbox = [(1, 420), (2, 400), (3, 9), (4, 380), (5, 3)];
    let archive = [(1, 410), (2, 8), (3, 390), (4, 370)];
    let minutes = |mail: &[(u32, i64)]| {
        let mail = mail.iter();
        mail.map(|(uid, days_old)| ServerMessage::new(*uid, "Minutes", *days_old, true))
            .collect::<Vec<_>>()
    };
    server.replace("INBOX", minutes(&inbox));
    server.replace("Archive", minutes(&archive));
    let profile = tempfile::tempdir().unwrap();
    let (core, host) = app_with(profile.path(), &server, &["reader"]).await;
    assert_eq!(stored(&core, "Minutes").await, 3);

    let mut found = Vec::new();
    let mut cursors = Vec::new();
    loop {
        let page = core
            .search_server("minutes".into(), vec![host.account_id], cursors, 1)
            .await
            .unwrap();
        assert!(page.failed.is_empty(), "{:?}", page.failed);
        found.extend(page.messages.iter().map(|message| message.id));
        cursors = page.cursors;
        if cursors.is_empty() {
            break;
        }
        assert!(found.len() < 20, "the search never ends");
    }
    let mut places = core
        .db
        .read(move |conn| {
            let mut places = Vec::new();
            for id in found {
                places.push(conn.query_row(
                    "SELECT f.path, m.uid FROM messages m JOIN folders f ON f.id = m.folder_id
                     WHERE m.id = ?1",
                    [id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?)),
                )?);
            }
            Ok(places)
        })
        .await
        .unwrap();
    places.sort_unstable();
    let of = |folder: &str, mail: &[(u32, i64)]| {
        let mail = mail.iter();
        mail.map(|(uid, _)| (folder.to_owned(), *uid))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        places,
        [of("Archive", &archive), of("INBOX", &inbox)].concat()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_page_through_a_server_search() {
    let server = ImapServer::start().await;
    let minutes = (1..=30)
        .map(|uid| ServerMessage::new(uid, "Minutes", 500 - i64::from(uid), true))
        .collect();
    server.replace("INBOX", minutes);
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader"]).await;
    let page = |cursor: &Value| json!({ "query": "minutes", "limit": 12, "cursor": cursor });

    let mut cursors = vec![Value::Null];
    let mut dates = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for size in [12, 12, 6] {
        let found = search(&mut host, page(cursors.last().unwrap())).await;
        let messages = found["messages"].as_array().unwrap();
        assert_eq!(messages.len(), size);
        for message in messages {
            dates.push(millis(&message["date"]));
            assert!(ids.insert(message["id"].as_i64().unwrap()));
        }
        cursors.push(found["next_cursor"].clone());
    }
    assert!(dates.is_sorted_by(|newer, older| newer > older));
    assert_eq!(cursors.pop(), Some(Value::Null), "nothing is left");

    // The same cursor gives the same page.
    let again = search(&mut host, page(&cursors[1])).await;
    assert_eq!(again["messages"].as_array().unwrap().len(), 12);

    // A changed cursor, or one of another search, is refused.
    let cursor = cursors[1].as_str().unwrap();
    for arguments in [
        json!({ "query": "minutes", "cursor": "" }),
        json!({ "query": "minutes", "cursor": format!("{cursor}0") }),
        json!({ "query": "minutes", "cursor": "1797000000000.4.0" }),
        json!({ "query": "minutes", "cursor": "\u{0}é{\"below\":[[1,2]]}" }),
        json!({ "query": "plans", "cursor": cursor }),
        json!({ "query": "minutes", "cursor": cursor, "account_id": host.account_id }),
    ] {
        let error = host
            .call("search_mail_server", arguments.clone())
            .await
            .unwrap_err();
        assert!(error.contains("That cursor"), "{arguments}: {error}");
    }

    // The user hides the folder between two pages.
    let inbox = folder_id(&core, host.account_id, "INBOX").await;
    core.update_agent_access(move |access| access.hidden_folders = [inbox].into())
        .await
        .unwrap();
    let hidden = search(&mut host, page(&cursors[1])).await;
    assert_eq!(hidden["messages"], json!([]));
    assert_eq!(hidden["next_cursor"], Value::Null);

    // An agent that goes on is stopped.
    let mut stopped = None;
    for _ in 0..10 {
        if let Err(error) = host.call("search_mail_server", page(&Value::Null)).await {
            stopped = Some(error);
            break;
        }
    }
    let stopped = stopped.expect("the searches are limited");
    assert!(stopped.contains("10 times a minute"), "{stopped}");
    // The mail on this device can still be searched.
    host.call("search_messages", json!({ "query": "minutes" }))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_search_names_the_accounts_that_it_could_not_search() {
    let server = ImapServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    last_run(
        profile.path(),
        server.port,
        &["reader", "team", "desk"],
        MailHistory::OneMonth,
    )
    .await;
    server.refuse("team", "AUTHENTICATIONFAILED");
    server.refuse("desk", "UNAVAILABLE");

    let core = start_app(profile.path()).await;
    core.start_accounts_now().await;
    let accounts = core.list_accounts().await.unwrap();
    let id = |user: &str| {
        accounts
            .iter()
            .find(|account| account.email.starts_with(user))
            .unwrap()
            .id
    };
    let (reader, team, desk) = (id("reader"), id("team"), id("desk"));
    assert!(synced(&core, reader).await);
    for (account_id, state) in [(team, "needs_reauth"), (desk, "offline")] {
        let mut now = String::new();
        for _ in 0..200 {
            let accounts = core.list_accounts().await.unwrap();
            let account = accounts.iter().find(|account| account.id == account_id);
            now = account.unwrap().sync_state.clone();
            if now == state {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(now, state);
    }
    change_store(
        &core,
        "INSERT INTO accounts (id, email, provider, auth_kind, username, incoming_host,
            incoming_port, smtp_host, smtp_port, created_at, mail_protocol, settings_json,
            sync_state)
         SELECT 99, 'pop@coverage.example', provider, auth_kind, 'pop', incoming_host,
            incoming_port, smtp_host, smtp_port, created_at, 'pop3', settings_json, 'idle'
         FROM accounts LIMIT 1;",
    )
    .await;
    let mut host = ConnectedHost::connect(Arc::clone(&core), profile.path()).await;

    let found = search(&mut host, json!({ "query": "invoice" })).await;
    assert_eq!(subjects(&found), ["Old invoice"]);
    assert_eq!(found["messages"][0]["account_id"], reader);
    // Nothing is left of the account that was searched.
    assert_eq!(found["next_cursor"], Value::Null);
    let problems = found["not_fully_searched"].as_array().unwrap();
    assert_eq!(problems.len(), 3, "{found}");
    for (account_id, reason, words) in [
        (team, "sign_in_needed", "must sign in again"),
        (desk, "offline", "is not connected"),
        (99, "not_searchable", "can't search this type of account"),
    ] {
        let problem = json!({ "account_id": account_id, "reason": reason });
        assert!(problems.contains(&problem), "{problem}: {found}");
        let line = text(&found)
            .lines()
            .find(|line| line.starts_with(&format!("The server of account {account_id} ")))
            .unwrap();
        assert!(line.contains(words), "{line}");
    }
    // The words of the server are not for agents.
    assert!(!found.to_string().contains("QA-7731"), "{found}");
}

/// Each entry of the activity log for a search of the servers, newest first.
/// None has the text of a query, whatever became of the call.
async fn logged_searches(
    core: &flectar_mail_core::Core,
    queries: &[&str],
) -> Vec<(flectar_mail_core::models::AgentOutcome, i64)> {
    let activity = core.agent_activity(100).await.unwrap();
    let searches = activity
        .iter()
        .filter(|entry| entry.tool == "search_mail_server");
    searches
        .map(|entry| {
            let entry_text = format!("{entry:?}").to_lowercase();
            for query in queries {
                assert!(!entry_text.contains(query), "{entry_text}");
            }
            (entry.outcome, entry.items)
        })
        .collect()
}

fn message_ids(answer: &Value) -> Vec<i64> {
    let messages = answer["messages"].as_array().unwrap().iter();
    messages
        .map(|message| message["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tool_list_tells_agents_when_to_search_the_mail_servers() {
    let profile = tempfile::tempdir().unwrap();
    let mut host = ConnectedHost::start(profile.path()).await;
    let tools = host.list_tools().await;
    let find = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap();
    let description = |name: &str| find(name)["description"].as_str().unwrap();

    // The search of this device names the tool for mail that isn't here.
    assert!(description("search_messages").contains("use search_mail_server"));
    for words in [
        "mail that isn't on this device yet",
        "10 times a minute",
        "use search_messages first",
        "not_fully_searched",
        "fewer messages than limit, or none, and still have a cursor",
    ] {
        let told = description("search_mail_server");
        assert!(told.contains(words), "{words}: {told}");
    }
    let tool = find("search_mail_server");
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    let schema = &tool["inputSchema"];
    let mut takes = schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .collect::<Vec<_>>();
    takes.sort();
    assert_eq!(takes, ["account_id", "cursor", "limit", "query"]);
    assert_eq!(schema["required"], json!(["query"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_searches_one_account_and_the_user_hides_it_between_two_pages() {
    let server = ImapServer::start().await;
    let minutes = [(1, 420), (2, 410), (3, 400)];
    server.replace(
        "INBOX",
        minutes
            .map(|(uid, days_old)| ServerMessage::new(uid, "Minutes", days_old, true))
            .to_vec(),
    );
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader", "team"]).await;
    let accounts = core.list_accounts().await.unwrap();
    let id = |user: &str| {
        let mut accounts = accounts.iter();
        accounts
            .find(|account| account.email.starts_with(user))
            .unwrap()
            .id
    };
    let (reader, team) = (id("reader"), id("team"));
    let of = |answer: &Value| {
        let messages = answer["messages"].as_array().unwrap().iter();
        messages
            .map(|message| message["account_id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };

    // Both accounts have the same mail.
    let both = search(&mut host, json!({ "query": "minutes", "limit": 2 })).await;
    let mut searched = of(&both);
    searched.sort_unstable();
    assert_eq!(searched, [reader, reader, team, team]);

    // Only the account that the agent names, on each page.
    let mut one = json!({ "query": "minutes", "limit": 2, "account_id": team });
    let first = search(&mut host, one.clone()).await;
    assert_eq!(of(&first), [team, team]);
    assert_eq!(first["sync"].as_array().unwrap().len(), 1);
    assert_eq!(first["sync"][0]["account_id"], team);
    one["cursor"] = first["next_cursor"].clone();
    let second = search(&mut host, one.clone()).await;
    assert_eq!(of(&second), [team]);
    assert!(!message_ids(&first).contains(&message_ids(&second)[0]));
    assert_eq!(second["next_cursor"], Value::Null);

    core.update_agent_access(move |access| access.hidden_accounts = [team].into())
        .await
        .unwrap();
    // The search of both goes on with the other account alone.
    let rest = search(
        &mut host,
        json!({ "query": "minutes", "limit": 2, "cursor": both["next_cursor"] }),
    )
    .await;
    assert_eq!(of(&rest), [reader]);
    assert!(!message_ids(&both).contains(&message_ids(&rest)[0]));
    assert_eq!(rest["next_cursor"], Value::Null);
    assert_eq!(rest["not_fully_searched"], json!([]));
    assert_eq!(rest["sync"].as_array().unwrap().len(), 1);
    assert!(!rest.to_string().contains("team@"), "{rest}");
    // A cursor from before opens nothing: the account is as one that isn't
    // there.
    let hidden = host
        .call("search_mail_server", one.clone())
        .await
        .unwrap_err();
    one["account_id"] = json!(9999);
    let missing = host.call("search_mail_server", one).await.unwrap_err();
    assert_eq!(hidden, missing);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_the_user_hides_between_two_pages_leaves_no_trace() {
    let server = ImapServer::start().await;
    for (folder, subject, newest) in [
        ("INBOX", "Minutes open", 400),
        ("Archive", "Minutes closed", 405),
    ] {
        let messages =
            (0..3).map(|at| ServerMessage::new(3 - at, subject, newest + i64::from(at) * 10, true));
        server.replace(folder, messages.collect());
    }
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader"]).await;
    let archive = folder_id(&core, host.account_id, "Archive").await;

    let mut page = json!({ "query": "minutes", "limit": 2 });
    let first = search(&mut host, page.clone()).await;
    assert_eq!(subjects(&first), ["Minutes open", "Minutes closed"]);
    page["cursor"] = first["next_cursor"].clone();
    assert!(page["cursor"].is_string());

    core.update_agent_access(move |access| access.hidden_folders = [archive].into())
        .await
        .unwrap();
    let second = search(&mut host, page).await;
    assert_eq!(subjects(&second), ["Minutes open", "Minutes open"]);
    assert_eq!(second["next_cursor"], Value::Null);
    assert_eq!(second["not_fully_searched"], json!([]));
    for trace in ["closed", "Archive"] {
        assert!(!second.to_string().contains(trace), "{second}");
    }
    // It is the rest of what a search that starts now finds.
    let now = search(&mut host, json!({ "query": "minutes" })).await;
    let mut expected = message_ids(&now);
    expected.retain(|id| !message_ids(&first).contains(id));
    assert_eq!(message_ids(&second), expected);
    assert_eq!(second["sync"], now["sync"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_cursor_goes_on_with_its_own_search_until_the_app_quits() {
    use flectar_mail_core::models::AgentOutcome::{Done, Failed};
    let server = ImapServer::start().await;
    let mail = (1..=8).map(|uid| {
        let subject = if uid % 2 == 0 { "Minutes" } else { "Report" };
        ServerMessage::new(uid, subject, 500 - i64::from(uid), true)
    });
    server.replace("INBOX", mail.collect());
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader"]).await;
    let page =
        |query: &str, cursor: &Value| json!({ "query": query, "limit": 2, "cursor": cursor });

    // Two searches at the same time, page by page.
    let minutes = search(&mut host, page("minutes", &Value::Null)).await;
    let reports = search(&mut host, page("report", &Value::Null)).await;
    let (of_minutes, of_reports) = (&minutes["next_cursor"], &reports["next_cursor"]);
    let more_minutes = search(&mut host, page("minutes", of_minutes)).await;
    let more_reports = search(&mut host, page("report", of_reports)).await;
    assert_eq!(subjects(&more_minutes), ["Minutes", "Minutes"]);
    assert_eq!(subjects(&more_reports), ["Report", "Report"]);
    // A cursor that was used gives the same messages again.
    let again = search(&mut host, page("minutes", of_minutes)).await;
    assert_eq!(message_ids(&again), message_ids(&more_minutes));
    assert!(
        message_ids(&minutes)
            .iter()
            .all(|id| !message_ids(&again).contains(id))
    );

    // One changed character, and the cursor of the other search.
    let mut changed = of_minutes.as_str().unwrap().to_owned();
    let last = changed.pop().unwrap();
    changed.push(if last == '0' { '1' } else { '0' });
    let unknown = host
        .call("search_mail_server", page("minutes", &json!(changed)))
        .await
        .unwrap_err();
    assert!(
        unknown.contains("Search again without a cursor"),
        "{unknown}"
    );
    let other = host
        .call("search_mail_server", page("minutes", of_reports))
        .await
        .unwrap_err();
    assert!(other.contains("from another search"), "{other}");

    // The app starts again. The agent hears what to do, and can do it.
    let next_run = tempfile::tempdir().unwrap();
    let mut host = ConnectedHost::connect(Arc::clone(&core), next_run.path()).await;
    let old = host
        .call("search_mail_server", page("minutes", of_minutes))
        .await
        .unwrap_err();
    assert_eq!(old, unknown);
    let anew = search(&mut host, page("minutes", &Value::Null)).await;
    assert_eq!(message_ids(&anew), message_ids(&minutes));

    assert_eq!(
        logged_searches(&core, &["minutes", "report"]).await,
        [
            (Done, 2),
            (Failed, 0),
            (Failed, 0),
            (Failed, 0),
            (Done, 2),
            (Done, 2),
            (Done, 2),
            (Done, 2),
            (Done, 2),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_eleventh_server_search_in_a_minute_tells_the_agent_to_wait() {
    use flectar_mail_core::models::AgentOutcome::{Done, Failed};
    let server = ImapServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let (core, mut host) = app_with(profile.path(), &server, &["reader"]).await;
    let query = json!({ "query": "invoice" });
    for _ in 0..10 {
        let found = search(&mut host, query.clone()).await;
        assert_eq!(subjects(&found), ["Old invoice"]);
    }
    let wait = host.call("search_mail_server", query).await.unwrap_err();
    assert!(wait.contains("10 times a minute"), "{wait}");
    assert!(wait.contains("Wait a minute, then try again"), "{wait}");

    let logged = logged_searches(&core, &["invoice"]).await;
    assert_eq!(logged[0], (Failed, 0));
    assert_eq!(logged[1..], [(Done, 1); 10]);
}
