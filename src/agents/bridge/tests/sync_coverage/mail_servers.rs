//! The search of the mail servers that agents ask for (flectar/mail#1702),
//! against the local IMAP server of the coverage tests.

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
    assert_eq!(found["coverage"], here["coverage"]);
    assert!(found["coverage"][0]["history_from"].is_string());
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
    assert_eq!(found["coverage"].as_array().unwrap().len(), 1);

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
