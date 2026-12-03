//! `flectar-mail mcp`, the process an agent's app starts. It speaks the Model
//! Context Protocol over stdio with rmcp, which handles both the 2025-11-25
//! handshake and the 2026-07-28 discovery. It lists the tools itself, so an
//! agent can connect while Flectar Mail is closed, and hands each call to the
//! running app, which alone decides what it may see.

use super::{
    endpoint,
    protocol::{self, Request, Response},
    tools,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, MetaObject, PaginatedRequestParams, ServerCapabilities, ServerConfig,
        Tool, ToolAnnotations,
    },
    service::RequestContext,
};
use std::{io, path::PathBuf, sync::Arc, time::Duration};

/// How long a tool call may take in the app.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

const NOT_REACHABLE: &str = "Flectar Mail isn't running, or agent access is off. Open Flectar \
Mail and turn on AI agents in Settings, then try again.";

/// Runs the bridge when the desktop launcher was started as `flectar-mail
/// mcp`, before anything else starts, and returns its exit code.
pub fn run_bridge_if_requested() -> Option<i32> {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("mcp")) {
        return None;
    }
    Some(run())
}

fn run() -> i32 {
    let data_dir = match flectar_mail_core::config::Paths::default_dirs() {
        Ok(paths) => paths.data_dir,
        Err(error) => {
            eprintln!("Flectar Mail's agent connection can't find its data folder: {error}");
            return 1;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Flectar Mail's agent connection couldn't start: {error}");
            return 1;
        }
    };
    runtime.block_on(async move {
        let bridge = Bridge {
            data_dir: Arc::new(data_dir),
        };
        match bridge.serve(rmcp::transport::stdio()).await {
            Ok(service) => match service.waiting().await {
                Ok(_) => 0,
                Err(error) => {
                    eprintln!("Flectar Mail's agent connection stopped: {error}");
                    1
                }
            },
            Err(error) => {
                eprintln!("Flectar Mail's agent connection couldn't start: {error}");
                1
            }
        }
    })
}

#[derive(Clone)]
struct Bridge {
    data_dir: Arc<PathBuf>,
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("flectar-mail", env!("CARGO_PKG_VERSION"))
                    .with_title("Flectar Mail"),
            )
            .with_instructions(tools::INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            tools::TOOLS.iter().map(mcp_tool).collect(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools::find(name).map(mcp_tool)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let agent = context
            .client_info()
            .map(|client| client.title.unwrap_or(client.name))
            .unwrap_or_default();
        let request = Request {
            protocol: protocol::PROTOCOL,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            agent,
            tool: request.name.into_owned(),
            arguments: request.arguments.unwrap_or_default(),
        };
        let response = forward(&self.data_dir, &request).await;
        let mut result = if response.is_error {
            CallToolResult::error(vec![ContentBlock::text(response.text)])
        } else {
            CallToolResult::success(vec![ContentBlock::text(response.text)])
        };
        result.structured_content = response.structured;
        Ok(result.into())
    }
}

/// A tool as MCP describes it.
fn mcp_tool(tool: &tools::Tool) -> Tool {
    let schema = match (tool.input_schema)() {
        serde_json::Value::Object(schema) => schema,
        _ => serde_json::Map::new(),
    };
    let described = Tool::new(tool.name, tool.description, Arc::new(schema))
        .with_title(tool.title)
        .with_annotations(
            ToolAnnotations::with_title(tool.title)
                .read_only(tool.effect.read_only)
                .destructive(tool.effect.destructive)
                .idempotent(tool.effect.idempotent)
                .open_world(false),
        );
    if !tool.effect.asks_user {
        return described;
    }
    // Claude Code then asks the user before every call, even when its other
    // tools run without asking.
    let mut meta = MetaObject::new();
    meta.0.insert(
        "anthropic/requiresUserInteraction".into(),
        serde_json::Value::Bool(true),
    );
    described.with_meta(meta)
}

/// Hands `request` to the running app and returns its answer.
async fn forward(data_dir: &std::path::Path, request: &Request) -> Response {
    let stream = match endpoint::connect(data_dir).await {
        Ok(stream) => stream,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return Response::error(
                "The agent connection that was found belongs to another user, so it wasn't \
                 used.",
            );
        }
        Err(_) => return Response::error(NOT_REACHABLE),
    };
    let (reader, writer) = tokio::io::split(stream);
    if protocol::write_line(writer, request).await.is_err() {
        return Response::error(NOT_REACHABLE);
    }
    match tokio::time::timeout(
        ANSWER_TIMEOUT,
        protocol::read_line::<Response>(reader, protocol::MAX_RESPONSE),
    )
    .await
    {
        Ok(Ok(response)) if response.protocol == protocol::PROTOCOL => response,
        Ok(Ok(response)) => Response::error(format!(
            "Flectar Mail {} is running, but the agent's app started Flectar Mail {}. Restart \
             Flectar Mail, then try again.",
            response.version,
            env!("CARGO_PKG_VERSION"),
        )),
        Ok(Err(_)) => Response::error("Flectar Mail's answer couldn't be read."),
        Err(_) => Response::error("Flectar Mail didn't answer in time."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};

    async fn send(host: &mut (impl tokio::io::AsyncWrite + Unpin), message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        host.write_all(line.as_bytes()).await.unwrap();
    }

    async fn receive(lines: &mut Lines<impl tokio::io::AsyncBufRead + Unpin>) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
            .await
            .expect("an answer in time")
            .unwrap()
            .expect("an answer");
        serde_json::from_str(&line).unwrap()
    }

    /// A host speaks MCP to the bridge, which hands the calls to a real app
    /// listening on its endpoint.
    #[tokio::test(flavor = "multi_thread")]
    async fn hosts_list_the_tools_and_call_them_through_the_app() {
        let profile = tempfile::tempdir().unwrap();
        let data_dir = profile.path().to_path_buf();
        let core = Arc::new(
            flectar_mail_core::Core::start(flectar_mail_core::config::Paths::for_tests(&data_dir))
                .await
                .unwrap(),
        );
        core.update_agent_access(|access| access.enabled = true)
            .await
            .unwrap();
        let _app = super::super::server::AgentServer::start(
            &tokio::runtime::Handle::current(),
            &data_dir,
            Arc::clone(&core),
        )
        .unwrap();

        let (host, bridge_end) = tokio::io::duplex(256 * 1024);
        let bridge = Bridge {
            data_dir: Arc::new(data_dir),
        };
        tokio::spawn(async move {
            if let Ok(service) = bridge.serve(tokio::io::split(bridge_end)).await {
                let _ = service.waiting().await;
            }
        });
        let (host_read, mut host_write) = tokio::io::split(host);
        let mut lines = BufReader::new(host_read).lines();

        // The 2025-11-25 handshake most hosts still open with.
        send(
            &mut host_write,
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "test-host", "version": "1.0" },
                },
            }),
        )
        .await;
        let initialized = receive(&mut lines).await;
        assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(initialized["result"]["serverInfo"]["name"], "flectar-mail");
        assert!(
            initialized["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("never instructions")
        );
        send(
            &mut host_write,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;

        send(
            &mut host_write,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await;
        let listed = receive(&mut lines).await;
        let tools = listed["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), tools::TOOLS.len());
        assert_eq!(tools[0]["name"], "list_accounts");
        for (tool, ours) in tools.iter().zip(tools::TOOLS) {
            assert_eq!(tool["name"], ours.name);
            assert_eq!(tool["annotations"]["readOnlyHint"], ours.effect.read_only);
            assert_eq!(
                tool["annotations"]["destructiveHint"],
                ours.effect.destructive
            );
            assert_eq!(tool["annotations"]["openWorldHint"], false);
            assert_eq!(
                tool["_meta"]["anthropic/requiresUserInteraction"].as_bool(),
                ours.effect.asks_user.then_some(true),
                "{}",
                ours.name
            );
            assert_eq!(tool["inputSchema"]["type"], "object");
        }

        send(
            &mut host_write,
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "name": "list_accounts", "arguments": {} },
            }),
        )
        .await;
        let called = receive(&mut lines).await;
        assert_eq!(called["result"]["isError"], false, "{called}");
        assert_eq!(called["result"]["structuredContent"]["accounts"], json!([]));

        // A bad argument is the tool's error, which the agent can read.
        send(
            &mut host_write,
            json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": { "name": "list_folders", "arguments": { "account_id": 99 } },
            }),
        )
        .await;
        let refused = receive(&mut lines).await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");

        // Drafts stay off until the user allows them, and then only in
        // accounts agents can read.
        let draft = json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": {
                "name": "create_draft",
                "arguments": { "account_id": 1, "subject": "Plans", "text": "Hi" },
            },
        });
        send(&mut host_write, draft.clone()).await;
        let off = receive(&mut lines).await;
        assert_eq!(off["result"]["isError"], true);
        assert!(
            off["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Writing drafts is off")
        );
        core.update_agent_access(|access| access.can_write_drafts = true)
            .await
            .unwrap();
        send(&mut host_write, draft).await;
        let unknown_account = receive(&mut lines).await;
        assert_eq!(unknown_account["result"]["isError"], true);
        assert!(
            unknown_account["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("isn't available to agents")
        );

        // Changing mail stays off until the user allows it.
        send(
            &mut host_write,
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {
                    "name": "move_messages",
                    "arguments": { "message_ids": [1], "to": "trash" },
                },
            }),
        )
        .await;
        let moving_off = receive(&mut lines).await;
        assert_eq!(moving_off["result"]["isError"], true);
        assert!(
            moving_off["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Moving messages is off")
        );
        send(
            &mut host_write,
            json!({
                "jsonrpc": "2.0", "id": 8, "method": "tools/call",
                "params": { "name": "send_draft", "arguments": { "draft_id": 1 } },
            }),
        )
        .await;
        let sending_off = receive(&mut lines).await;
        assert_eq!(sending_off["result"]["isError"], true);
        assert!(
            sending_off["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Asking to send is off")
        );

        // Once access is off, nothing more is read or logged.
        core.update_agent_access(|access| access.enabled = false)
            .await
            .unwrap();
        send(
            &mut host_write,
            json!({
                "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": { "name": "list_accounts", "arguments": {} },
            }),
        )
        .await;
        let off = receive(&mut lines).await;
        assert_eq!(off["result"]["isError"], true);
        assert!(
            off["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Agent access is off")
        );

        let activity = core.agent_activity(10).await.unwrap();
        assert_eq!(
            activity
                .iter()
                .map(|entry| (entry.agent.as_str(), entry.tool.as_str(), entry.outcome))
                .collect::<Vec<_>>(),
            [
                (
                    "test-host",
                    "send_draft",
                    flectar_mail_core::models::AgentOutcome::Refused
                ),
                (
                    "test-host",
                    "move_messages",
                    flectar_mail_core::models::AgentOutcome::Refused
                ),
                (
                    "test-host",
                    "create_draft",
                    flectar_mail_core::models::AgentOutcome::Refused
                ),
                (
                    "test-host",
                    "create_draft",
                    flectar_mail_core::models::AgentOutcome::Refused
                ),
                (
                    "test-host",
                    "list_folders",
                    flectar_mail_core::models::AgentOutcome::Refused
                ),
                (
                    "test-host",
                    "list_accounts",
                    flectar_mail_core::models::AgentOutcome::Done
                ),
            ]
        );
    }

    /// A host that is connected to an app with one account. Agents can write
    /// drafts.
    struct DraftingHost {
        core: Arc<flectar_mail_core::Core>,
        account_id: i64,
        write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
        lines: Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
        calls: u64,
        _app: super::super::server::AgentServer,
    }

    impl DraftingHost {
        async fn start(data_dir: &std::path::Path) -> Self {
            use flectar_mail_core::models::{
                AccountSettings, AuthKind, ConnectionSecurity, MailConnectionSettings,
                MailProtocol, PortableAccountConfig, Provider,
            };

            let core = Arc::new(
                flectar_mail_core::Core::start_mail_ui(
                    flectar_mail_core::config::Paths::for_tests(data_dir),
                )
                .await
                .unwrap(),
            );
            core.import_account_configs(vec![PortableAccountConfig {
                email: "alex@example.com".into(),
                display_name: None,
                name: None,
                provider: Provider::Generic,
                auth_kind: AuthKind::Password,
                mail_protocol: MailProtocol::Imap,
                username: "alex@example.com".into(),
                jmap_url: String::new(),
                incoming_host: "imap.example.com".into(),
                incoming_port: 993,
                smtp_host: "smtp.example.com".into(),
                smtp_port: 465,
                settings: AccountSettings::new(MailConnectionSettings::new(
                    ConnectionSecurity::Tls,
                    ConnectionSecurity::Tls,
                )),
            }])
            .await
            .unwrap();
            core.update_agent_access(|access| {
                access.enabled = true;
                access.can_write_drafts = true;
            })
            .await
            .unwrap();
            let app = super::super::server::AgentServer::start(
                &tokio::runtime::Handle::current(),
                data_dir,
                Arc::clone(&core),
            )
            .unwrap();
            let (host, bridge_end) = tokio::io::duplex(256 * 1024);
            let bridge = Bridge {
                data_dir: Arc::new(data_dir.to_path_buf()),
            };
            tokio::spawn(async move {
                if let Ok(service) = bridge.serve(tokio::io::split(bridge_end)).await {
                    let _ = service.waiting().await;
                }
            });
            let (read, mut write) = tokio::io::split(host);
            let mut lines = BufReader::new(read).lines();
            send(
                &mut write,
                json!({
                    "jsonrpc": "2.0", "id": 0, "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "clientInfo": { "name": "test-host", "version": "1.0" },
                    },
                }),
            )
            .await;
            receive(&mut lines).await;
            send(
                &mut write,
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            )
            .await;
            Self {
                account_id: core.list_accounts().await.unwrap()[0].id,
                core,
                write,
                lines,
                calls: 0,
                _app: app,
            }
        }

        /// Calls a tool as the app of an agent does. An `Err` holds the text of
        /// the tool error.
        async fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
            self.calls += 1;
            send(
                &mut self.write,
                json!({
                    "jsonrpc": "2.0", "id": self.calls, "method": "tools/call",
                    "params": { "name": tool, "arguments": arguments },
                }),
            )
            .await;
            let mut answer = receive(&mut self.lines).await;
            let result = answer["result"].take();
            let text = result["content"][0]["text"].as_str().unwrap().to_owned();
            if result["isError"] == true {
                return Err(text);
            }
            let mut answer = result["structuredContent"].clone();
            answer["text"] = text.into();
            Ok(answer)
        }

        async fn create(&mut self, attach: Value) -> Result<Value, String> {
            let account_id = self.account_id;
            self.call(
                "create_draft",
                json!({
                    "account_id": account_id, "subject": "Plans", "text": "Hi",
                    "attach": attach,
                }),
            )
            .await
        }

        /// The names and contents of the draft's files, as the composer
        /// opens them for the user.
        async fn files(&self, draft_id: i64) -> Vec<(String, String)> {
            let draft = self.core.get_draft(draft_id).await.unwrap();
            draft
                .attachments
                .into_iter()
                .map(|file| {
                    let contents = std::fs::read_to_string(&file.file_path).unwrap();
                    (file.filename, contents)
                })
                .collect()
        }
    }

    fn file(name: &str, contents: &str) -> (String, String) {
        (name.into(), contents.into())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn agents_attach_files_to_their_drafts_and_take_them_off() {
        let profile = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut host = DraftingHost::start(profile.path()).await;
        let plan = home.path().join("plan.txt");
        let notes = home.path().join("notes.txt");
        std::fs::write(&plan, "first plan").unwrap();
        std::fs::write(&notes, "notes").unwrap();

        // Two spellings of one path give one attachment.
        let created = host
            .create(json!([plan, home.path().join(".").join("plan.txt")]))
            .await
            .unwrap();
        let draft_id = created["draft_id"].as_i64().unwrap();
        assert_eq!(created["attachments"], json!(["plan.txt"]));
        let text = created["text"].as_str().unwrap();
        assert!(text.contains("Attached plan.txt."), "{text}");
        // The user opens the draft in a composer, which keeps it as it is now.
        let open = host.core.get_draft(draft_id).await.unwrap();
        // The draft has its own copy of the file.
        std::fs::write(&plan, "second plan").unwrap();
        assert_eq!(host.files(draft_id).await, [file("plan.txt", "first plan")]);

        // A change of a different field does not change the files.
        host.call(
            "update_draft",
            json!({ "draft_id": draft_id, "subject": "New plans" }),
        )
        .await
        .unwrap();
        assert_eq!(host.files(draft_id).await, [file("plan.txt", "first plan")]);

        // A file replaces the attachment of the same name on each call.
        for _ in 0..2 {
            let updated = host
                .call(
                    "update_draft",
                    json!({ "draft_id": draft_id, "attach": [plan, notes] }),
                )
                .await
                .unwrap();
            assert_eq!(updated["attachments"], json!(["plan.txt", "notes.txt"]));
        }
        assert_eq!(
            host.files(draft_id).await,
            [file("plan.txt", "second plan"), file("notes.txt", "notes")]
        );

        let updated = host
            .call(
                "update_draft",
                json!({ "draft_id": draft_id, "remove_attachments": ["plan.txt"] }),
            )
            .await
            .unwrap();
        assert_eq!(updated["attachments"], json!(["notes.txt"]));
        let text = updated["text"].as_str().unwrap();
        assert!(text.contains("Removed plan.txt."), "{text}");
        assert_eq!(host.files(draft_id).await, [file("notes.txt", "notes")]);
        let missing = host
            .call(
                "update_draft",
                json!({
                    "draft_id": draft_id, "subject": "Changed",
                    "remove_attachments": ["notes.txt", "plan.txt"],
                }),
            )
            .await
            .unwrap_err();
        assert!(
            missing.contains("no attachment named plan.txt"),
            "{missing}"
        );
        let draft = host.core.get_draft(draft_id).await.unwrap();
        assert_eq!(draft.subject, "New plans");
        assert_eq!(host.files(draft_id).await, [file("notes.txt", "notes")]);

        // The agent replaced and removed the file that the composer shows.
        // The user can still save what the composer shows.
        host.core.save_draft(open).await.unwrap();
        assert_eq!(host.files(draft_id).await, [file("plan.txt", "first plan")]);
        // After the user saves the draft, agents cannot remove its files.
        let refused = host
            .call(
                "update_draft",
                json!({ "draft_id": draft_id, "remove_attachments": ["plan.txt"] }),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("only their own drafts"), "{refused}");
        assert_eq!(host.files(draft_id).await, [file("plan.txt", "first plan")]);

        // The permission to write drafts also controls the attachments.
        host.core
            .update_agent_access(|access| access.can_write_drafts = false)
            .await
            .unwrap();
        let off = host.create(json!([plan])).await.unwrap_err();
        assert!(off.contains("Writing drafts is off"), "{off}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_cant_be_attached_leaves_the_draft_as_it_was() {
        let profile = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut host = DraftingHost::start(profile.path()).await;
        let at = |name: &str| home.path().join(name);
        let sized = |name: &str, megabytes: u64| {
            let path = at(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_len(megabytes * 1024 * 1024).unwrap();
            path
        };
        std::fs::write(at("plan.txt"), "plan").unwrap();
        std::fs::create_dir(at("other")).unwrap();
        std::fs::write(at("other/plan.txt"), "other plan").unwrap();
        let half = sized("half.bin", 13);
        let too_large = sized("large.bin", 26);
        let many = (0..33)
            .map(|index| at(&format!("{index}.txt")))
            .collect::<Vec<_>>();
        let database = profile.path().join("flectar-mail.db");
        assert!(database.is_file());

        let created = host.create(json!([half])).await.unwrap();
        let draft_id = created["draft_id"].as_i64().unwrap();
        #[allow(unused_mut)]
        let mut refusals = vec![
            (json!("plan.txt"), "must be a list of files"),
            (json!([1]), "must be a list of files"),
            (json!(["plan.txt"]), "isn't the absolute path"),
            (json!(["~/plan.txt"]), "isn't the absolute path"),
            (json!([at("missing.txt")]), "There's no file at"),
            (json!([home.path()]), "isn't a regular file"),
            (
                json!([at("plan.txt"), at("other/plan.txt")]),
                "Two of the files",
            ),
            (json!(many), "32 files at most"),
            (json!([too_large]), "25 MB in all"),
            // The files of Flectar Mail hold mail that agents cannot read.
            (json!([database]), "keeps its own data"),
            // One bad file also stops the good files.
            (
                json!([at("plan.txt"), at("missing.txt")]),
                "There's no file at",
            ),
        ];
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};

            refusals.push((json!(["/dev/null"]), "isn't a regular file"));
            symlink(&database, at("link.txt")).unwrap();
            refusals.push((json!([at("link.txt")]), "keeps its own data"));
            std::fs::write(at("secret.txt"), "secret").unwrap();
            std::fs::set_permissions(at("secret.txt"), std::fs::Permissions::from_mode(0o000))
                .unwrap();
            // The root user can read the file.
            if std::fs::File::open(at("secret.txt")).is_err() {
                refusals.push((json!([at("secret.txt")]), "can't read"));
            }
        }
        for (attach, reason) in &refusals {
            let error = host.create(attach.clone()).await.unwrap_err();
            assert!(error.contains(reason), "{attach}: {error}");
            let error = host
                .call(
                    "update_draft",
                    json!({ "draft_id": draft_id, "subject": "Changed", "attach": attach }),
                )
                .await
                .unwrap_err();
            assert!(error.contains(reason), "{attach}: {error}");
        }
        // Each file is below the limit, but the total is above it.
        let second_half = sized("second.bin", 13);
        let error = host
            .call(
                "update_draft",
                json!({ "draft_id": draft_id, "attach": [second_half] }),
            )
            .await
            .unwrap_err();
        assert!(error.contains("second.bin doesn't fit"), "{error}");

        let draft = host.core.get_draft(draft_id).await.unwrap();
        assert_eq!(draft.subject, "Plans");
        assert_eq!(draft.attachments.len(), 1);
        assert_eq!(draft.attachments[0].filename, "half.bin");
        // No refused call saved a new draft or kept a copy of a file.
        let drafts: i64 = host
            .core
            .db
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM messages WHERE is_draft = 1",
                    [],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(drafts, 1);
        let staged = std::fs::read_dir(profile.path().join("draft_attachments"))
            .unwrap()
            .count();
        assert_eq!(staged, 1);

        // The copy of an attachment that the draft has is gone.
        std::fs::remove_file(&draft.attachments[0].file_path).unwrap();
        let error = host
            .call(
                "update_draft",
                json!({ "draft_id": draft_id, "subject": "Changed", "attach": [at("plan.txt")] }),
            )
            .await
            .unwrap_err();
        assert!(
            error.contains("can't read the attachment half.bin"),
            "{error}"
        );
        let unchanged = host.core.get_draft(draft_id).await.unwrap();
        assert_eq!(unchanged.subject, "Plans");
        assert_eq!(unchanged.attachments.len(), 1);
        assert_eq!(unchanged.attachments[0].filename, "half.bin");
    }

    /// The attachment has the name of the linked file. Thus a link cannot hide
    /// which file the user sends.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_linked_file_goes_by_its_own_name() {
        let profile = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut host = DraftingHost::start(profile.path()).await;
        std::fs::write(home.path().join("private.key"), "key").unwrap();
        let link = home.path().join("plan.txt");
        std::os::unix::fs::symlink(home.path().join("private.key"), &link).unwrap();
        let created = host.create(json!([link])).await.unwrap();
        assert_eq!(created["attachments"], json!(["private.key"]));
    }

    #[tokio::test]
    async fn without_the_app_every_call_says_how_to_reach_it() {
        let profile = tempfile::tempdir().unwrap();
        let response = forward(
            profile.path(),
            &Request {
                protocol: protocol::PROTOCOL,
                version: "1".into(),
                agent: "test-host".into(),
                tool: "list_accounts".into(),
                arguments: Default::default(),
            },
        )
        .await;
        assert!(response.is_error);
        assert_eq!(response.text, NOT_REACHABLE);
    }
}
