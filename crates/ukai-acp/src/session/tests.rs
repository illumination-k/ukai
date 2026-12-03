//! End-to-end tests against an in-process mock agent over `Channel::duplex`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use agent_client_protocol::schema::v1::{
    AgentCapabilities, AuthMethodAgent, AuthMethodTerminal, AuthenticateResponse, AvailableCommand,
    AvailableCommandsUpdate, Diff, InitializeResponse, ListSessionsResponse, LoadSessionResponse,
    NewSessionResponse, PermissionOption, PermissionOptionKind, PromptCapabilities, PromptResponse,
    RequestPermissionOutcome, ResumeSessionResponse, SessionCapabilities,
    SessionConfigOptionCategory, SessionConfigSelectGroup, SessionConfigSelectOption, SessionInfo,
    SessionInfoUpdate, SessionListCapabilities, SessionResumeCapabilities,
    SetSessionConfigOptionResponse, StopReason, ToolCall, ToolCallUpdate, ToolCallUpdateFields,
    ToolKind, UnstructuredCommandInput, UsageUpdate, WriteTextFileRequest,
};
use agent_client_protocol::schema::v1::{
    AvailableCommandInput, ContentBlock, ContentChunk, EmbeddedResourceResource, ImageContent,
    ListSessionsRequest, PromptRequest, SessionConfigOptionValue, SessionId, SessionNotification,
    SessionUpdate, SetSessionConfigOptionRequest,
};
use agent_client_protocol::{Channel, ConnectionTo};
use tempfile::TempDir;

use super::*;
use crate::updates::Update;

const SESSION: &str = "mock-session";
/// A session the mock no longer has: loading or resuming it is not found.
const GONE: &str = "gone";

/// Which ways of continuing an earlier session the mock advertises.
#[derive(Debug, Clone, Copy, Default)]
struct Caps {
    load: bool,
    resume: bool,
    steering: bool,
    list: bool,
    /// Sessions need a sign-in first: see [`mock_agent`].
    auth: bool,
}

/// Behaviour is chosen by the prompt text:
/// - `hello`: two message chunks, then `end_turn`
/// - `write <path>`: writes `<path>` through the client, then `end_turn`
/// - `ask`: requests permission, echoes the chosen option id, then `end_turn`
/// - `fs`: says which `fs/*` methods the client offered, then `end_turn`
/// - `edit`: reports a tool call with a diff, then updates it with another
/// - `subagent`: starts a subagent's tool call, which reports a message and a
///   tool call of its own
/// - `blocks`: describes every block of the prompt, then `end_turn`
/// - `usage`: reports context use and cost, then `end_turn`
/// - `background`: a background task starts, progresses, and ends, as
///   claude-agent-acp reports one; then a flow run does, as a relay does
/// - `commands`: lists two slash commands, then `end_turn`
/// - `wait`: waits for a steer, says `steered: <text>`, then `end_turn`
/// - anything else: the prompt fails
///
/// A steer outside a `wait` turn answers `promptRequired`.
///
/// `session/load` replays one user and one agent message before answering;
/// it and `session/resume` answer [`GONE`] with "resource not found".
/// `session/list` answers two sessions in `cwd`, one page each.
/// Every session starts with [`mock_config`]'s settings; setting one answers
/// with it changed, and an unknown one fails.
///
/// With [`Caps::auth`] it offers the sign-ins `login` and `key` (and a
/// `terminal` one, which a client that does not say it runs them is not to
/// see), and `session/new` answers `auth_required` until `login` is used;
/// `key` fails with "no key set".
fn mock_agent(caps: Caps) -> impl ConnectTo<Client> {
    let offered_fs = Arc::new(std::sync::Mutex::new(String::new()));
    let signed_in = Arc::new(AtomicBool::new(!caps.auth));
    // Where a running `wait` turn takes its steer.
    let waiting = Arc::new(std::sync::Mutex::new(
        None::<tokio::sync::oneshot::Sender<String>>,
    ));
    Agent
        .builder()
        .name("mock")
        .on_receive_request(
            {
                let offered_fs = offered_fs.clone();
                async move |request: InitializeRequest, responder, _cx| {
                    let fs = &request.client_capabilities.fs;
                    if let Ok(mut offered) = offered_fs.lock() {
                        *offered =
                            format!("read={} write={}", fs.read_text_file, fs.write_text_file);
                    }
                    let session_caps = SessionCapabilities::new()
                        .resume(caps.resume.then(SessionResumeCapabilities::new))
                        .list(caps.list.then(SessionListCapabilities::new));
                    let mut meta = agent_client_protocol::schema::v1::Meta::new();
                    if caps.steering {
                        meta.insert("steering".into(), serde_json::json!({ "supported": true }));
                    }
                    responder.respond(
                        InitializeResponse::new(request.protocol_version)
                            .meta(meta)
                            .agent_capabilities(
                                AgentCapabilities::new()
                                    .load_session(caps.load)
                                    .session_capabilities(session_caps)
                                    .prompt_capabilities(
                                        PromptCapabilities::new()
                                            .image(true)
                                            .embedded_context(true),
                                    ),
                            )
                            .agent_info(Implementation::new("mock", "1.0.0").title("Mock Agent"))
                            .auth_methods(if caps.auth {
                                mock_auth_methods()
                            } else {
                                Vec::new()
                            }),
                    )
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: LoadSessionRequest, responder, cx: ConnectionTo<Client>| {
                if *request.session_id.0 == *GONE {
                    return responder.respond_with_error(
                        agent_client_protocol::Error::resource_not_found(Some(GONE.into())),
                    );
                }
                for update in [
                    SessionUpdate::UserMessageChunk(ContentChunk::new("earlier question".into())),
                    SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Image(
                        ImageContent::new("aGk=", "image/png"),
                    ))),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new("earlier answer".into())),
                ] {
                    cx.send_notification(SessionNotification::new(
                        request.session_id.clone(),
                        update,
                    ))?;
                }
                responder.respond(LoadSessionResponse::new().config_options(mock_config(None)))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: ListSessionsRequest, responder, _cx| {
                let cwd = request.cwd.unwrap_or_default();
                let response = match request.cursor.as_deref() {
                    None => ListSessionsResponse::new(vec![
                        SessionInfo::new("earlier", cwd)
                            .title("Fix the build")
                            .updated_at("2026-10-14T12:00:00Z"),
                    ])
                    .next_cursor("2"),
                    Some(_) => ListSessionsResponse::new(vec![SessionInfo::new("oldest", cwd)]),
                };
                responder.respond(response)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: ResumeSessionRequest, responder, _cx| {
                if *request.session_id.0 == *GONE {
                    return responder.respond_with_error(
                        agent_client_protocol::Error::resource_not_found(Some(GONE.into())),
                    );
                }
                responder.respond(ResumeSessionResponse::new().config_options(mock_config(None)))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let signed_in = signed_in.clone();
                async move |_: NewSessionRequest, responder, _cx| {
                    if !signed_in.load(Ordering::SeqCst) {
                        return responder
                            .respond_with_error(agent_client_protocol::Error::auth_required());
                    }
                    responder
                        .respond(NewSessionResponse::new(SESSION).config_options(mock_config(None)))
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: AuthenticateRequest, responder, _cx| match &*request.method_id.0 {
                "login" => {
                    signed_in.store(true, Ordering::SeqCst);
                    responder.respond(AuthenticateResponse::new())
                }
                "key" => responder.respond_with_error(
                    agent_client_protocol::Error::internal_error().data("no key set"),
                ),
                _ => responder.respond_with_error(agent_client_protocol::Error::invalid_params()),
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: SetSessionConfigOptionRequest, responder, _cx| {
                if !["model", "fast"].contains(&&*request.config_id.0) {
                    return responder
                        .respond_with_error(agent_client_protocol::Error::invalid_params());
                }
                responder.respond(SetSessionConfigOptionResponse::new(mock_config(Some(
                    &request.value,
                ))))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let waiting = waiting.clone();
                async move |request: PromptRequest, responder, cx: ConnectionTo<Client>| {
                    let offered_fs = offered_fs.lock().map(|o| o.clone()).unwrap_or_default();
                    let steered = if let Some(ContentBlock::Text(text)) = request.prompt.first()
                        && text.text == "wait"
                    {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if let Ok(mut waiting) = waiting.lock() {
                            *waiting = Some(tx);
                        }
                        Some(rx)
                    } else {
                        None
                    };
                    let text = match request.prompt.first() {
                        Some(ContentBlock::Text(text)) => text.text.clone(),
                        _ => String::new(),
                    };
                    let blocks = describe_blocks(&request.prompt);
                    // Waiting on the client from inside a handler would hold the
                    // dispatch loop, so the turn runs in its own task.
                    cx.spawn({
                        let cx = cx.clone();
                        async move {
                            let session = SessionId::new(SESSION);
                            let say = |text: &str| {
                                cx.send_notification(SessionNotification::new(
                                    session.clone(),
                                    SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                        ContentBlock::from(text.to_owned()),
                                    )),
                                ))
                            };
                            if let Some(steered) = steered {
                                let text = steered.await.unwrap_or_default();
                                say(&format!("steered: {text}"))?;
                            } else if text == "hello" {
                                say("Hel")?;
                                say("lo")?;
                            } else if text == "fs" {
                                say(&offered_fs)?;
                            } else if text == "blocks" {
                                say(&blocks)?;
                            } else if text == "tokens" {
                                return responder.respond(
                                    PromptResponse::new(StopReason::EndTurn).usage(
                                        agent_client_protocol::schema::v1::Usage::new(30, 20, 10)
                                            .thought_tokens(4),
                                    ),
                                );
                            } else if text == "background" {
                                for update in [
                                    serde_json::json!({
                                        "sessionUpdate": "async_task_spawned",
                                        "asyncTaskId": "t1",
                                        "name": "Bash",
                                        "taskType": "local_bash",
                                        "description": "npm run build",
                                        "showInTranscript": true,
                                        "canStop": true,
                                    }),
                                    serde_json::json!({
                                        "sessionUpdate": "async_task_progress",
                                        "asyncTaskId": "t1",
                                        "summary": "compiling",
                                    }),
                                    serde_json::json!({
                                        "sessionUpdate": "async_task_state_update",
                                        "asyncTaskId": "t1",
                                        "state": "completed",
                                    }),
                                ] {
                                    cx.send_notification(untyped(
                                        "session/update",
                                        serde_json::json!({ "sessionId": SESSION, "update": update }),
                                    ))?;
                                }
                                for state in ["running", "ended"] {
                                    cx.send_notification(untyped(
                                        BACKGROUND_METHOD,
                                        serde_json::json!({
                                            "sessionId": SESSION,
                                            "id": "flow:weekly",
                                            "title": "flow weekly",
                                            "state": state,
                                        }),
                                    ))?;
                                }
                            } else if text == "usage" {
                                cx.send_notification(SessionNotification::new(
                                    session.clone(),
                                    SessionUpdate::UsageUpdate(
                                        UsageUpdate::new(53_000, 200_000).cost(
                                            agent_client_protocol::schema::v1::Cost::new(
                                                0.045, "USD",
                                            ),
                                        ),
                                    ),
                                ))?;
                            } else if text == "title" {
                                for info in [
                                    SessionInfoUpdate::new().title("Fix the build"),
                                    SessionInfoUpdate::new().updated_at("2026-10-14T12:00:00Z"),
                                    SessionInfoUpdate::new().title(None::<String>),
                                ] {
                                    cx.send_notification(SessionNotification::new(
                                        session.clone(),
                                        SessionUpdate::SessionInfoUpdate(info),
                                    ))?;
                                }
                            } else if text == "commands" {
                                cx.send_notification(SessionNotification::new(
                                    session.clone(),
                                    SessionUpdate::AvailableCommandsUpdate(
                                        AvailableCommandsUpdate::new(vec![
                                            AvailableCommand::new("compact", "Compact the context"),
                                            AvailableCommand::new("review", "Review a change")
                                                .input(AvailableCommandInput::Unstructured(
                                                    UnstructuredCommandInput::new("pr number"),
                                                )),
                                        ]),
                                    ),
                                ))?;
                            } else if text == "edit" {
                                let update = |update| {
                                    cx.send_notification(SessionNotification::new(
                                        session.clone(),
                                        update,
                                    ))
                                };
                                update(SessionUpdate::ToolCall(
                                    ToolCall::new("edit-1", "Edit a.txt").content(vec![
                                        Diff::new("/p/a.txt", "new").old_text("old").into(),
                                    ]),
                                ))?;
                                update(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                                    "edit-1",
                                    ToolCallUpdateFields::new()
                                        .content(vec![Diff::new("/p/b.txt", "created").into()]),
                                )))?;
                            } else if text == "subagent" {
                                let mut meta = agent_client_protocol::schema::v1::Meta::new();
                                meta.insert(
                                    "claudeCode".into(),
                                    serde_json::json!({ "parentToolUseId": "task-1" }),
                                );
                                for update in [
                                    SessionUpdate::ToolCall(ToolCall::new("task-1", "Explore")),
                                    SessionUpdate::AgentMessageChunk(
                                        ContentChunk::new("found it".into()).meta(meta.clone()),
                                    ),
                                    SessionUpdate::ToolCall(
                                        ToolCall::new("grep-1", "grep").meta(meta),
                                    ),
                                ] {
                                    cx.send_notification(SessionNotification::new(
                                        session.clone(),
                                        update,
                                    ))?;
                                }
                            } else if let Some(path) = text.strip_prefix("write ") {
                                cx.send_request(WriteTextFileRequest::new(
                                    session.clone(),
                                    path,
                                    "<h1>report</h1>",
                                ))
                                .block_task()
                                .await?;
                            } else if text == "ask" {
                                let response = cx
                                    .send_request(RequestPermissionRequest::new(
                                        session.clone(),
                                        ToolCallUpdate::new(
                                            "call-1",
                                            ToolCallUpdateFields::new()
                                                .title("rm -rf build")
                                                .kind(ToolKind::Execute),
                                        ),
                                        vec![
                                            PermissionOption::new(
                                                "allow",
                                                "Allow",
                                                PermissionOptionKind::AllowOnce,
                                            ),
                                            PermissionOption::new(
                                                "reject",
                                                "Reject",
                                                PermissionOptionKind::RejectOnce,
                                            ),
                                        ],
                                    ))
                                    .block_task()
                                    .await?;
                                match response.outcome {
                                    RequestPermissionOutcome::Selected(selected) => {
                                        say(&selected.option_id.0)?;
                                    }
                                    _ => say("cancelled")?,
                                }
                            } else {
                                return responder.respond_with_error(
                                    agent_client_protocol::Error::invalid_params(),
                                );
                            }
                            responder.respond(PromptResponse::new(StopReason::EndTurn))
                        }
                    })
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: UntypedMessage, responder, _cx| {
                if !caps.steering || request.method() != STEER_METHOD {
                    return responder
                        .respond_with_error(agent_client_protocol::Error::method_not_found());
                }
                let turn = waiting.lock().ok().and_then(|mut w| w.take());
                let Some(turn) = turn else {
                    return responder.respond(serde_json::json!({ "outcome": "promptRequired" }));
                };
                let text = request.params()["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let _ = turn.send(text);
                responder.respond(serde_json::json!({ "outcome": "injected" }))
            },
            agent_client_protocol::on_receive_request!(),
        )
}

/// A grouped model select and a boolean, with `set` applied to whichever it fits.
fn mock_auth_methods() -> Vec<AuthMethod> {
    vec![
        AuthMethod::Agent(AuthMethodAgent::new("login", "Log in")),
        AuthMethod::Agent(
            AuthMethodAgent::new("key", "API key").description("Uses MOCK_API_KEY".to_owned()),
        ),
        AuthMethod::Terminal(AuthMethodTerminal::new("tui", "Log in in a terminal")),
    ]
}

/// What [`SessionEvent::AuthRequired`] offers of [`mock_auth_methods`].
fn mock_auth_choices() -> Vec<AuthChoice> {
    vec![
        AuthChoice {
            id: "login".into(),
            name: "Log in".into(),
            description: None,
        },
        AuthChoice {
            id: "key".into(),
            name: "API key".into(),
            description: Some("Uses MOCK_API_KEY".into()),
        },
    ]
}

fn mock_config(set: Option<&SessionConfigOptionValue>) -> Vec<SessionConfigOption> {
    let model = set
        .and_then(SessionConfigOptionValue::as_value_id)
        .map_or_else(|| "sonnet".into(), |id| id.0.to_string());
    let fast = set.and_then(SessionConfigOptionValue::as_bool) == Some(true);
    vec![
        SessionConfigOption::select(
            "model",
            "Model",
            model,
            vec![SessionConfigSelectGroup::new(
                "claude",
                "Claude",
                vec![
                    SessionConfigSelectOption::new("sonnet", "Sonnet"),
                    SessionConfigSelectOption::new("opus", "Opus").description("Most capable"),
                ],
            )],
        )
        .category(SessionConfigOptionCategory::Model),
        SessionConfigOption::boolean("fast", "Fast mode", fast),
    ]
}

/// [`mock_config`] as the client reports it.
fn config(model: &str, fast: bool) -> Vec<ConfigOption> {
    let choice = |value: &str, name: &str, description: Option<&str>| ConfigChoice {
        value: value.into(),
        name: name.into(),
        description: description.map(str::to_owned),
        group: Some("Claude".into()),
    };
    vec![
        ConfigOption {
            id: "model".into(),
            name: "Model".into(),
            description: None,
            category: Some("model".into()),
            value: ConfigValue::Select {
                current: model.into(),
                choices: vec![
                    choice("sonnet", "Sonnet", None),
                    choice("opus", "Opus", Some("Most capable")),
                ],
            },
        },
        ConfigOption {
            id: "fast".into(),
            name: "Fast mode".into(),
            description: None,
            category: None,
            value: ConfigValue::Toggle(fast),
        },
    ]
}

/// `kind:detail` per prompt block, joined with `,`.
fn describe_blocks(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .map(|block| match block {
            ContentBlock::Text(text) => format!("text:{}", text.text),
            ContentBlock::Image(image) => format!("image:{}:{}", image.mime_type, image.data),
            ContentBlock::Resource(resource) => match &resource.resource {
                EmbeddedResourceResource::TextResourceContents(text) => {
                    format!("resource:{}:{}", text.uri, text.text)
                }
                _ => "resource:blob".to_owned(),
            },
            ContentBlock::ResourceLink(link) => format!("link:{}:{}", link.name, link.uri),
            _ => "other".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

struct Harness {
    _dir: TempDir,
    root: PathBuf,
    handle: SessionHandle,
    events: mpsc::UnboundedReceiver<SessionEvent>,
}

impl Harness {
    async fn start() -> Self {
        let (harness, before_ready) = Self::connect(Caps::default(), None).await;
        assert_eq!(before_ready, vec![ready(SESSION, RestoreOutcome::Fresh)]);
        harness
    }

    /// Connect and collect events up to and including `Ready`.
    async fn connect(caps: Caps, restore: Option<&str>) -> (Self, Vec<SessionEvent>) {
        Self::connect_with(caps, restore, true).await
    }

    /// Start a session that checks for updates with `check`, without
    /// waiting for anything.
    fn checking(restore: Option<&str>, check: UpdateCheck) -> Self {
        Self::spawn(
            Caps {
                load: true,
                ..Caps::default()
            },
            restore,
            true,
            Some(check),
        )
    }

    /// [`Self::connect`], offering `fs/*` only when `fs` is set.
    async fn connect_with(
        caps: Caps,
        restore: Option<&str>,
        fs: bool,
    ) -> (Self, Vec<SessionEvent>) {
        let mut harness = Self::spawn(caps, restore, fs, None);
        let seen = harness.until_ready().await;
        (harness, seen)
    }

    fn spawn(
        caps: Caps,
        restore: Option<&str>,
        fs: bool,
        update_check: Option<UpdateCheck>,
    ) -> Self {
        Self::spawn_signing_in(caps, restore, fs, update_check, None)
    }

    /// [`Self::spawn`], signing in with `auth` when the agent asks.
    fn spawn_signing_in(
        caps: Caps,
        restore: Option<&str>,
        fs: bool,
        update_check: Option<UpdateCheck>,
        auth: Option<&str>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let root = dir.path().canonicalize().unwrap_or_else(|e| panic!("{e}"));
        let (client_end, agent_end) = Channel::duplex();
        tokio::spawn(mock_agent(caps).connect_to(agent_end));
        let options = SessionOptions {
            cwd: root.clone(),
            fs_root: fs.then(|| FsRoot::new(&root).unwrap_or_else(|e| panic!("{e}"))),
            restore: restore.map(str::to_owned),
            update_check,
            auth: auth.map(str::to_owned),
        };
        let (handle, events) = spawn_on(client_end, None, ReconnectPolicy::NEVER, options);
        Self {
            _dir: dir,
            root,
            handle,
            events,
        }
    }

    /// Events up to and including `Ready`.
    async fn until_ready(&mut self) -> Vec<SessionEvent> {
        let mut seen = Vec::new();
        loop {
            let event = self.next().await;
            let ready = matches!(event, SessionEvent::Ready { .. });
            seen.push(event);
            if ready {
                return seen;
            }
        }
    }

    /// The next event, past the `TurnStarted` every prompt sends first
    /// (`announces_the_turn_start` checks it with [`Self::next_raw`]).
    async fn next(&mut self) -> SessionEvent {
        loop {
            let event = self.next_raw().await;
            if event != SessionEvent::TurnStarted {
                return event;
            }
        }
    }

    async fn next_raw(&mut self) -> SessionEvent {
        match tokio::time::timeout(Duration::from_secs(5), self.events.recv()).await {
            Ok(Some(event)) => event,
            Ok(None) => panic!("event channel closed"),
            Err(_) => panic!("timed out waiting for a session event"),
        }
    }

    /// Prompt and collect events through the end of the turn.
    async fn turn(&mut self, prompt: &str) -> Vec<SessionEvent> {
        assert!(self.handle.prompt(prompt));
        self.until_turn_end().await
    }

    async fn until_turn_end(&mut self) -> Vec<SessionEvent> {
        let mut seen = Vec::new();
        loop {
            let event = self.next().await;
            let last = matches!(
                event,
                SessionEvent::TurnEnded { .. }
                    | SessionEvent::PromptFailed { .. }
                    | SessionEvent::Closed { .. }
            );
            seen.push(event);
            if last {
                return seen;
            }
        }
    }
}

fn end_turn() -> SessionEvent {
    SessionEvent::TurnEnded {
        stop_reason: "end_turn".into(),
        tokens: None,
    }
}

#[tokio::test]
async fn streams_message_chunks_before_turn_end() {
    let mut harness = Harness::start().await;
    assert_eq!(
        harness.turn("hello").await,
        vec![
            SessionEvent::AgentMessage { text: "Hel".into() },
            SessionEvent::AgentMessage { text: "lo".into() },
            end_turn(),
        ]
    );
}

/// An update that leaves the title out says nothing about it.
#[tokio::test]
async fn translates_session_titles() {
    let mut harness = Harness::start().await;
    assert_eq!(
        harness.turn("title").await,
        vec![
            SessionEvent::Title {
                title: Some("Fix the build".into()),
            },
            SessionEvent::Title { title: None },
            end_turn(),
        ]
    );
}

#[tokio::test]
async fn translates_available_commands() {
    let mut harness = Harness::start().await;
    assert_eq!(
        harness.turn("commands").await,
        vec![
            SessionEvent::Commands {
                commands: vec![
                    SlashCommand {
                        name: "compact".into(),
                        description: "Compact the context".into(),
                        hint: None,
                    },
                    SlashCommand {
                        name: "review".into(),
                        description: "Review a change".into(),
                        hint: Some("pr number".into()),
                    },
                ],
            },
            end_turn(),
        ]
    );
}

#[tokio::test]
async fn failed_prompt_keeps_session_usable() {
    let mut harness = Harness::start().await;
    let events = harness.turn("unknown").await;
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::PromptFailed { .. }]
    ));
    assert_eq!(harness.turn("hello").await.last(), Some(&end_turn()));
}

#[tokio::test]
async fn writes_files_inside_root() {
    let mut harness = Harness::start().await;
    let target = harness.root.join("reports/r.html");
    let events = harness.turn(&format!("write {}", target.display())).await;
    assert_eq!(
        events,
        vec![
            SessionEvent::FileWritten {
                path: target.clone()
            },
            end_turn()
        ]
    );
    assert_eq!(
        std::fs::read_to_string(&target).ok().as_deref(),
        Some("<h1>report</h1>")
    );
}

#[tokio::test]
async fn refuses_writes_outside_root() {
    let mut harness = Harness::start().await;
    let outside = Path::new("/tmp/ukai-should-not-exist/x.html");
    let events = harness.turn(&format!("write {}", outside.display())).await;
    // The agent's request fails, so its turn fails with it.
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::PromptFailed { .. }] | [SessionEvent::Closed { .. }]
    ));
    assert!(!outside.exists());
}

#[tokio::test]
async fn offers_fs_only_with_a_root() {
    let mut harness = Harness::start().await;
    assert_eq!(
        harness.turn("fs").await,
        vec![
            SessionEvent::AgentMessage {
                text: "read=true write=true".into()
            },
            end_turn()
        ]
    );

    let (mut harness, _) = Harness::connect_with(Caps::default(), None, false).await;
    assert_eq!(
        harness.turn("fs").await,
        vec![
            SessionEvent::AgentMessage {
                text: "read=false write=false".into()
            },
            end_turn()
        ]
    );
    // An agent that writes anyway is refused, and nothing reaches the disk.
    let target = harness.root.join("r.html");
    let events = harness.turn(&format!("write {}", target.display())).await;
    assert!(matches!(
        events.as_slice(),
        [SessionEvent::PromptFailed { .. }] | [SessionEvent::Closed { .. }]
    ));
    assert!(!target.exists());
}

#[tokio::test]
async fn permission_round_trip() {
    let mut harness = Harness::start().await;
    assert!(harness.handle.prompt("ask"));
    let SessionEvent::PermissionRequested {
        id,
        tool_call,
        title,
        kind,
        options,
    } = harness.next().await
    else {
        panic!("expected a permission request");
    };
    assert_eq!(tool_call, "call-1");
    assert_eq!(title, "rm -rf build");
    assert_eq!(kind.as_deref(), Some("execute"));
    assert_eq!(
        options
            .iter()
            .map(|option| (option.id.as_str(), option.kind.as_str()))
            .collect::<Vec<_>>(),
        [("allow", "allow_once"), ("reject", "reject_once")]
    );
    assert!(harness.handle.resolve_permission(id, Some("reject".into())));
    assert_eq!(
        harness.until_turn_end().await,
        vec![
            SessionEvent::AgentMessage {
                text: "reject".into()
            },
            end_turn()
        ]
    );
}

#[tokio::test]
async fn cancel_answers_pending_permission() {
    let mut harness = Harness::start().await;
    assert!(harness.handle.prompt("ask"));
    assert!(matches!(
        harness.next().await,
        SessionEvent::PermissionRequested { .. }
    ));
    assert!(harness.handle.cancel());
    assert_eq!(
        harness.until_turn_end().await,
        vec![
            SessionEvent::AgentMessage {
                text: "cancelled".into()
            },
            end_turn()
        ]
    );
}

#[tokio::test]
async fn dropping_the_handle_closes_the_session() {
    let Harness {
        handle, mut events, ..
    } = Harness::start().await;
    drop(handle);
    let closed = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
    assert!(matches!(closed, Ok(Some(SessionEvent::Closed { .. }))));
}

fn ready(session_id: &str, restore: RestoreOutcome) -> SessionEvent {
    SessionEvent::Ready {
        agent: Some("Mock Agent".into()),
        session_id: session_id.into(),
        restore,
        prompt: PromptCaps {
            image: true,
            embedded_context: true,
            steering: false,
        },
        config: config("sonnet", false),
        list_sessions: false,
    }
}

#[tokio::test]
async fn lists_sessions_across_pages() {
    let caps = Caps {
        list: true,
        ..Caps::default()
    };
    let (mut harness, events) = Harness::connect(caps, None).await;
    assert!(matches!(
        events.last(),
        Some(SessionEvent::Ready {
            list_sessions: true,
            ..
        })
    ));
    assert!(harness.handle.list_sessions());
    assert_eq!(
        harness.next().await,
        SessionEvent::Sessions {
            sessions: vec![
                PastSession {
                    id: "earlier".into(),
                    title: Some("Fix the build".into()),
                    updated_at: Some("2026-10-14T12:00:00Z".into()),
                },
                PastSession {
                    id: "oldest".into(),
                    title: None,
                    updated_at: None,
                },
            ],
        }
    );
}

#[tokio::test]
async fn tool_calls_carry_their_diffs() {
    let mut harness = Harness::start().await;
    let events = harness.turn("edit").await;
    assert_eq!(
        events,
        vec![
            SessionEvent::ToolCall {
                id: "edit-1".into(),
                title: "Edit a.txt".into(),
                kind: "other".into(),
                status: ToolStatus::Pending,
                diffs: vec![FileDiff {
                    path: "/p/a.txt".into(),
                    old_text: Some("old".into()),
                    new_text: "new".into(),
                }],
            },
            SessionEvent::ToolCallUpdate {
                id: "edit-1".into(),
                title: None,
                status: None,
                diffs: Some(vec![FileDiff {
                    path: "/p/b.txt".into(),
                    old_text: None,
                    new_text: "created".into(),
                }]),
            },
            end_turn(),
        ]
    );
}

#[tokio::test]
async fn subagent_updates_name_their_parent() {
    let mut harness = Harness::start().await;
    let events = harness.turn("subagent").await;
    let subagent = |event| SessionEvent::Subagent {
        parent: "task-1".into(),
        event: Box::new(event),
    };
    assert_eq!(
        events,
        vec![
            SessionEvent::ToolCall {
                id: "task-1".into(),
                title: "Explore".into(),
                kind: "other".into(),
                status: ToolStatus::Pending,
                diffs: vec![],
            },
            subagent(SessionEvent::AgentMessage {
                text: "found it".into(),
            }),
            subagent(SessionEvent::ToolCall {
                id: "grep-1".into(),
                title: "grep".into(),
                kind: "other".into(),
                status: ToolStatus::Pending,
                diffs: vec![],
            }),
            end_turn(),
        ]
    );
}

#[tokio::test]
async fn reports_usage() {
    let mut harness = Harness::start().await;
    let events = harness.turn("usage").await;
    assert_eq!(
        events,
        vec![
            SessionEvent::Usage(Usage {
                used: 53_000,
                size: 200_000,
                cost: Some(Cost {
                    amount: 0.045,
                    currency: "USD".into(),
                }),
            }),
            end_turn(),
        ]
    );
}

#[tokio::test]
async fn reports_background_work() {
    let mut harness = Harness::start().await;
    let task = |id: &str, title: &str| {
        SessionEvent::BackgroundStarted(Background {
            id: id.into(),
            title: title.into(),
            kind: BackgroundKind::Task,
        })
    };
    assert_eq!(
        harness.turn("background").await,
        vec![
            task("t1", "npm run build"),
            SessionEvent::BackgroundEnded { id: "t1".into() },
            task("flow:weekly", "flow weekly"),
            SessionEvent::BackgroundEnded {
                id: "flow:weekly".into()
            },
            end_turn(),
        ]
    );
}

#[tokio::test]
async fn announces_the_turn_start() {
    let mut harness = Harness::start().await;
    assert!(harness.handle.prompt("hello"));
    assert_eq!(harness.next_raw().await, SessionEvent::TurnStarted);
}

#[tokio::test]
async fn reports_the_tokens_a_turn_took() {
    let mut harness = Harness::start().await;
    let events = harness.turn("tokens").await;
    assert_eq!(
        events,
        vec![SessionEvent::TurnEnded {
            stop_reason: "end_turn".into(),
            tokens: Some(TokenUsage {
                total: 30,
                input: 20,
                output: 10,
                thought: Some(4),
                cached_read: None,
                cached_write: None,
            }),
        }]
    );
}

#[tokio::test]
async fn prompts_carry_their_attachments() {
    let mut harness = Harness::start().await;
    let prompt = Prompt {
        text: "blocks".into(),
        attachments: vec![
            Attachment::Image {
                mime_type: "image/png".into(),
                data: b"png".to_vec(),
            },
            Attachment::Text {
                uri: "file:///p/a.txt".into(),
                text: "hi".into(),
            },
            Attachment::Link {
                name: "b.bin".into(),
                uri: "file:///p/b.bin".into(),
            },
        ],
    };
    assert!(harness.handle.prompt(prompt));
    assert_eq!(
        harness.until_turn_end().await,
        vec![
            SessionEvent::AgentMessage {
                text: "text:blocks,image:image/png:cG5n,resource:file:///p/a.txt:hi,link:b.bin:file:///p/b.bin"
                    .into()
            },
            end_turn(),
        ]
    );
}

#[tokio::test]
async fn load_replays_history_before_ready() {
    let caps = Caps {
        load: true,
        resume: true,
        ..Caps::default()
    };
    let (_harness, events) = Harness::connect(caps, Some("earlier")).await;
    assert_eq!(
        events,
        vec![
            SessionEvent::UserMessage {
                text: "earlier question".into()
            },
            SessionEvent::UserImage {
                url: "data:image/png;base64,aGk=".into()
            },
            SessionEvent::AgentMessage {
                text: "earlier answer".into()
            },
            ready("earlier", RestoreOutcome::Replayed),
        ]
    );
}

#[rstest::rstest]
#[case::resume_without_load(Caps { resume: true, ..Caps::default() }, "earlier", RestoreOutcome::Resumed)]
#[case::neither(Caps::default(), SESSION, RestoreOutcome::Unsupported)]
#[tokio::test]
async fn falls_back_when_load_is_unavailable(
    #[case] caps: Caps,
    #[case] session_id: &str,
    #[case] outcome: RestoreOutcome,
) {
    let (mut harness, events) = Harness::connect(caps, Some("earlier")).await;
    assert_eq!(events, vec![ready(session_id, outcome)]);
    assert_eq!(harness.turn("hello").await.last(), Some(&end_turn()));
}

#[rstest::rstest]
#[case::load(Caps { load: true, ..Caps::default() })]
#[case::resume(Caps { resume: true, ..Caps::default() })]
#[tokio::test]
async fn starts_a_new_session_when_the_agent_lost_the_old_one(#[case] caps: Caps) {
    let (mut harness, events) = Harness::connect(caps, Some(GONE)).await;
    assert_eq!(events, vec![ready(SESSION, RestoreOutcome::Missing)]);
    assert_eq!(harness.turn("hello").await.last(), Some(&end_turn()));
}

#[tokio::test]
async fn set_config_reports_the_agents_new_settings() {
    let mut harness = Harness::start().await;
    assert!(
        harness
            .handle
            .set_config("model", ConfigInput::Select("opus".into()))
    );
    assert_eq!(
        harness.next().await,
        SessionEvent::ConfigChanged {
            options: config("opus", false)
        }
    );
    assert!(harness.handle.set_config("fast", ConfigInput::Toggle(true)));
    assert_eq!(
        harness.next().await,
        SessionEvent::ConfigChanged {
            options: config("sonnet", true)
        }
    );
    assert!(harness.handle.set_config("nope", ConfigInput::Toggle(true)));
    assert!(matches!(
        harness.next().await,
        SessionEvent::ConfigFailed { .. }
    ));
    // The session goes on.
    assert_eq!(harness.turn("hello").await.last(), Some(&end_turn()));
}

async fn steering_harness() -> Harness {
    let caps = Caps {
        steering: true,
        ..Caps::default()
    };
    let (harness, before_ready) = Harness::connect(caps, None).await;
    assert!(matches!(
        before_ready.last(),
        Some(SessionEvent::Ready {
            prompt: PromptCaps { steering: true, .. },
            ..
        })
    ));
    harness
}

#[tokio::test]
async fn steering_joins_the_running_turn() {
    let mut harness = steering_harness().await;
    assert!(harness.handle.prompt("wait"));
    // Let the turn start before steering it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(harness.handle.steer("left instead"));
    assert_eq!(
        harness.until_turn_end().await,
        vec![
            SessionEvent::AgentMessage {
                text: "steered: left instead".into()
            },
            end_turn()
        ]
    );
}

#[tokio::test]
async fn a_steer_after_the_turn_starts_one() {
    let mut harness = steering_harness().await;
    assert!(harness.handle.steer("hello"));
    assert_eq!(harness.next().await, SessionEvent::TurnRunning);
    assert_eq!(
        harness.until_turn_end().await,
        vec![
            SessionEvent::AgentMessage { text: "Hel".into() },
            SessionEvent::AgentMessage { text: "lo".into() },
            end_turn()
        ]
    );
}

#[tokio::test]
async fn a_rejected_steer_is_reported() {
    let mut harness = Harness::start().await;
    assert!(harness.handle.steer("hello"));
    assert!(matches!(
        harness.next().await,
        SessionEvent::SteerFailed { .. }
    ));
}

/// An [`UpdateCheck`] that says `latest` for every package.
fn latest_is(latest: &'static str) -> UpdateCheck {
    UpdateCheck::new(move |_| async move { Some(latest.to_owned()) })
}

#[tokio::test]
async fn asks_before_creating_a_session_on_an_outdated_agent() {
    let mut harness = Harness::checking(None, latest_is("1.2.0"));
    assert_eq!(
        harness.next().await,
        SessionEvent::UpdateAvailable(Update {
            package: "mock".into(),
            current: "1.0.0".into(),
            latest: "1.2.0".into(),
        })
    );
    // Nothing is created while the user decides.
    let waiting = tokio::time::timeout(Duration::from_millis(100), harness.events.recv()).await;
    assert!(waiting.is_err(), "{waiting:?}");
    assert!(harness.handle.proceed());
    assert_eq!(
        harness.until_ready().await,
        vec![ready(SESSION, RestoreOutcome::Fresh)]
    );
}

#[tokio::test]
async fn dropping_the_handle_while_asked_ends_without_a_session() {
    let Harness {
        handle, mut events, ..
    } = Harness::checking(None, latest_is("1.2.0"));
    assert!(matches!(
        events.recv().await,
        Some(SessionEvent::UpdateAvailable(_))
    ));
    drop(handle);
    let closed = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
    assert_eq!(
        closed.ok().flatten(),
        Some(SessionEvent::Closed { error: None })
    );
}

#[tokio::test]
async fn reports_a_restart_that_did_not_update() {
    let mut harness = Harness::checking(None, latest_is("1.2.0").expecting("1.2.0"));
    assert_eq!(
        harness.until_ready().await,
        vec![
            SessionEvent::UpdateMissed(Update {
                package: "mock".into(),
                current: "1.0.0".into(),
                latest: "1.2.0".into(),
            }),
            ready(SESSION, RestoreOutcome::Fresh),
        ]
    );
}

#[rstest::rstest]
#[case::up_to_date(None, "1.0.0")]
#[case::unknown_latest(None, "unknown")]
// A restored session may be the one another pane is using.
#[case::restored(Some("earlier"), "1.2.0")]
#[tokio::test]
async fn starts_without_asking(#[case] restore: Option<&str>, #[case] latest: &'static str) {
    let mut harness = Harness::checking(restore, latest_is(latest));
    let events = harness.until_ready().await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::UpdateAvailable(_))),
        "{events:?}"
    );
}

/// What [`Server`] keeps from one connection to the next, as `ukai-relay` does.
#[derive(Default)]
struct Kept {
    /// Every update of [`SESSION`], with the user's prompts, for a load to replay.
    history: Vec<SessionUpdate>,
    /// The connection attached now (numbered from 1) and its client.
    attached: Option<(u32, ConnectionTo<Client>)>,
    /// The running `slow` turn: the connection it came over, and its answer.
    turn: Option<(u32, Responder<PromptResponse>)>,
    connections: u32,
    /// Connections still to turn away.
    refuse: u32,
    /// Say the agent cannot load sessions.
    no_load: bool,
    task: Option<tokio::task::JoinHandle<()>>,
}

/// An agent whose session and turns outlive the connections to it. A
/// `slow` prompt says `part 1` and runs until [`Server::finish`]; any other
/// says `Hel`, `lo`, and ends. A load replays the history and then, when a
/// turn runs, says so with `_ukai/turn_state`.
#[derive(Clone, Default)]
struct Server(Arc<std::sync::Mutex<Kept>>);

impl Server {
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A new connection; a refused one closes before answering anything.
    fn dial(&self) -> Channel {
        let (client_end, agent_end) = Channel::duplex();
        let mut kept = self.kept();
        kept.connections += 1;
        if kept.refuse > 0 {
            kept.refuse -= 1;
            drop(agent_end);
            return client_end;
        }
        let agent = keeping_agent(self.clone(), kept.connections);
        kept.task = Some(tokio::spawn(async move {
            let _ = agent.connect_to(agent_end).await;
        }));
        client_end
    }

    /// Drop the connection, as a proxy in front of the agent might.
    fn cut(&self) {
        let mut kept = self.kept();
        kept.attached = None;
        if let Some(task) = kept.task.take() {
            task.abort();
        }
    }

    /// The agent says `text`, to whoever is attached.
    fn say(&self, text: &str) {
        let update = SessionUpdate::AgentMessageChunk(ContentChunk::new(text.to_owned().into()));
        let mut kept = self.kept();
        kept.history.push(update.clone());
        if let Some((_, cx)) = &kept.attached {
            let _ = cx.send_notification(SessionNotification::new(SESSION, update));
        }
    }

    /// The agent says `text` and it never reaches the client, as when the
    /// connection drops with it on the way.
    fn lose(&self, text: &str) {
        self.kept()
            .history
            .push(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                text.to_owned().into(),
            )));
    }

    /// End the running turn: in answer to its prompt when that came over the
    /// connection attached now, else with `_ukai/turn_state`.
    fn finish(&self) {
        let mut kept = self.kept();
        let Some((conn, responder)) = kept.turn.take() else {
            return;
        };
        match &kept.attached {
            Some((now, _)) if *now == conn => {
                let _ = responder.respond(PromptResponse::new(StopReason::EndTurn));
            }
            Some((_, cx)) => {
                let _ = cx.send_notification(turn_state("idle"));
            }
            None => {}
        }
    }
}

fn turn_state(state: &str) -> UntypedMessage {
    untyped(
        TURN_STATE_METHOD,
        serde_json::json!({ "sessionId": SESSION, "state": state, "stopReason": "end_turn" }),
    )
}

fn untyped(method: &str, params: serde_json::Value) -> UntypedMessage {
    UntypedMessage::new(method, params).unwrap_or_else(|e| panic!("{e}"))
}

/// The agent end of connection `conn` to `server`.
fn keeping_agent(server: Server, conn: u32) -> impl ConnectTo<Client> {
    Agent
        .builder()
        .name("keeper")
        .on_receive_request(
            {
                let server = server.clone();
                async move |request: InitializeRequest, responder, cx: ConnectionTo<Client>| {
                    let load = {
                        let mut kept = server.kept();
                        kept.attached = Some((conn, cx));
                        !kept.no_load
                    };
                    responder.respond(
                        InitializeResponse::new(request.protocol_version)
                            .agent_capabilities(
                                AgentCapabilities::new()
                                    .load_session(load)
                                    .prompt_capabilities(
                                        PromptCapabilities::new()
                                            .image(true)
                                            .embedded_context(true),
                                    ),
                            )
                            .agent_info(Implementation::new("mock", "1.0.0").title("Mock Agent")),
                    )
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_: NewSessionRequest, responder, _cx| {
                responder
                    .respond(NewSessionResponse::new(SESSION).config_options(mock_config(None)))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let server = server.clone();
                async move |request: LoadSessionRequest, responder, cx: ConnectionTo<Client>| {
                    let (history, running) = {
                        let kept = server.kept();
                        (kept.history.clone(), kept.turn.is_some())
                    };
                    for update in history {
                        cx.send_notification(SessionNotification::new(
                            request.session_id.clone(),
                            update,
                        ))?;
                    }
                    responder
                        .respond(LoadSessionResponse::new().config_options(mock_config(None)))?;
                    if running {
                        cx.send_notification(turn_state("running"))?;
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, _cx| {
                let text = match request.prompt.first() {
                    Some(ContentBlock::Text(text)) => text.text.clone(),
                    _ => String::new(),
                };
                server
                    .kept()
                    .history
                    .push(SessionUpdate::UserMessageChunk(ContentChunk::new(
                        text.clone().into(),
                    )));
                if text == "slow" {
                    server.say("part 1");
                    server.kept().turn = Some((conn, responder));
                    return Ok(());
                }
                server.say("Hel");
                server.say("lo");
                responder.respond(PromptResponse::new(StopReason::EndTurn))
            },
            agent_client_protocol::on_receive_request!(),
        )
}

/// Quick to try and quick to give up, so the tests do not wait.
fn quickly() -> ReconnectPolicy {
    ReconnectPolicy {
        initial: Duration::from_millis(10),
        max_delay: Duration::from_millis(40),
        jitter: 0.0,
        max_attempts: 3,
        budget: Duration::from_secs(5),
    }
}

impl Harness {
    /// A new session on `server`, reconnecting to it as `policy` says.
    async fn keeping(server: &Server, policy: ReconnectPolicy) -> Self {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let root = dir.path().canonicalize().unwrap_or_else(|e| panic!("{e}"));
        let options = SessionOptions {
            cwd: root.clone(),
            fs_root: None,
            restore: None,
            update_check: None,
            auth: None,
        };
        let dialer = server.clone();
        let (handle, events) = spawn_on(
            server.dial(),
            Some(Box::new(move || dialer.dial())),
            policy,
            options,
        );
        let mut harness = Self {
            _dir: dir,
            root,
            handle,
            events,
        };
        assert_eq!(
            harness.until_ready().await,
            vec![ready(SESSION, RestoreOutcome::Fresh)]
        );
        harness
    }

    /// Events up to and including `Closed`.
    async fn until_closed(&mut self) -> Vec<SessionEvent> {
        let mut seen = Vec::new();
        loop {
            let event = self.next().await;
            let closed = matches!(event, SessionEvent::Closed { .. });
            seen.push(event);
            if closed {
                return seen;
            }
        }
    }
}

fn said(text: &str) -> SessionEvent {
    SessionEvent::AgentMessage { text: text.into() }
}

#[tokio::test]
async fn a_turn_goes_on_across_a_dropped_connection() {
    let server = Server::default();
    let mut harness = Harness::keeping(&server, quickly()).await;
    assert!(harness.handle.prompt("slow"));
    assert_eq!(harness.next().await, said("part 1"));
    server.lose("part 2");
    server.cut();
    assert_eq!(
        harness.next().await,
        SessionEvent::Reconnecting { attempt: 1 }
    );
    // The replay brings back what the client saw and what it missed.
    assert_eq!(
        harness.until_ready().await,
        vec![
            SessionEvent::UserMessage {
                text: "slow".into()
            },
            said("part 1"),
            said("part 2"),
            ready(SESSION, RestoreOutcome::Replayed),
        ]
    );
    assert_eq!(harness.next().await, SessionEvent::TurnRunning);
    server.say("part 3");
    assert_eq!(harness.next().await, said("part 3"));
    server.finish();
    assert_eq!(harness.next().await, end_turn());
    assert_eq!(
        harness.turn("hello").await,
        vec![said("Hel"), said("lo"), end_turn()]
    );
    assert_eq!(server.kept().connections, 2);
}

#[tokio::test]
async fn a_connection_dropped_while_idle_comes_back_for_the_next_prompt() {
    let server = Server::default();
    let mut harness = Harness::keeping(&server, quickly()).await;
    assert_eq!(harness.turn("hello").await.last(), Some(&end_turn()));
    server.cut();
    assert_eq!(harness.next().await, SessionEvent::Detached);
    // Nothing needs the agent yet, and commands that need no agent do not count.
    assert!(harness.handle.cancel());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.kept().connections, 1);
    assert!(harness.events.is_empty());

    assert!(harness.handle.prompt("hello"));
    assert_eq!(
        harness.next().await,
        SessionEvent::Reconnecting { attempt: 1 }
    );
    assert_eq!(
        harness.until_ready().await,
        vec![
            SessionEvent::UserMessage {
                text: "hello".into()
            },
            said("Hel"),
            said("lo"),
            ready(SESSION, RestoreOutcome::Replayed),
        ]
    );
    // The prompt that needed the agent goes once the session is back.
    assert_eq!(
        harness.until_turn_end().await,
        vec![said("Hel"), said("lo"), end_turn()]
    );
    assert_eq!(server.kept().connections, 2);
}

#[rstest::rstest]
#[case::during_a_turn(true)]
#[case::idle_then_prompted(false)]
#[tokio::test]
async fn gives_up_after_repeated_failures(#[case] running: bool) {
    let server = Server::default();
    let mut harness = Harness::keeping(&server, quickly()).await;
    if running {
        assert!(harness.handle.prompt("slow"));
        assert_eq!(harness.next().await, said("part 1"));
    } else {
        assert_eq!(harness.turn("hello").await.last(), Some(&end_turn()));
    }
    server.kept().refuse = u32::MAX;
    server.cut();
    let mut expected = Vec::new();
    if !running {
        assert_eq!(harness.next().await, SessionEvent::Detached);
        assert!(harness.handle.prompt("hello"));
    }
    expected.extend((1..=3).map(|attempt| SessionEvent::Reconnecting { attempt }));
    if !running {
        expected.push(SessionEvent::PromptFailed {
            message: "not sent: the agent could not be reached".into(),
        });
    }
    let mut seen = harness.until_closed().await;
    let closed = seen.pop();
    assert_eq!(seen, expected);
    assert!(
        matches!(&closed, Some(SessionEvent::Closed { error: Some(error) })
            if error.contains("could not reconnect in 3 attempts")),
        "{closed:?}"
    );
    assert_eq!(server.kept().connections, 4);
}

#[tokio::test]
async fn an_agent_that_cannot_load_ends_with_its_connection() {
    let server = Server::default();
    server.kept().no_load = true;
    let mut harness = Harness::keeping(&server, quickly()).await;
    assert!(harness.handle.prompt("slow"));
    assert_eq!(harness.next().await, said("part 1"));
    server.cut();
    let closed = harness.next().await;
    assert!(
        matches!(&closed, SessionEvent::Closed { error: Some(error) }
            if error.contains("closed the connection during the turn")),
        "{closed:?}"
    );
    assert_eq!(server.kept().connections, 1);
}

#[test]
fn a_relay_reads_an_update_as_a_client_hears_it() {
    let params = serde_json::json!({
        "sessionId": "s1",
        "update": { "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "hm" } }
    });
    assert_eq!(
        update_event(&params),
        Some(SessionEvent::AgentThought { text: "hm".into() })
    );
    assert_eq!(update_event(&serde_json::json!({ "nope": 1 })), None);
}

#[rstest::rstest]
#[case::a_task(
    serde_json::json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "t1", "name": "Bash", "taskType": "local_bash", "description": " sleep 9 " }),
    Some(SessionEvent::BackgroundStarted(Background { id: "t1".into(), title: "sleep 9".into(), kind: BackgroundKind::Task })),
)]
#[case::a_turn_of_its_own(
    serde_json::json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "a1", "name": "Claude is working", "taskType": "turn", "description": "" }),
    Some(SessionEvent::BackgroundStarted(Background { id: "a1".into(), title: "Claude is working".into(), kind: BackgroundKind::Turn })),
)]
#[case::unnamed(
    serde_json::json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "t1" }),
    Some(SessionEvent::BackgroundStarted(Background { id: "t1".into(), title: "background task".into(), kind: BackgroundKind::Task })),
)]
#[case::progress(serde_json::json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": "t1", "summary": "x" }), None)]
#[case::still_running(serde_json::json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "t1", "state": "running" }), None)]
#[case::paused(serde_json::json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "t1", "state": "paused" }), None)]
#[case::completed(serde_json::json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "t1", "state": "completed" }), Some(SessionEvent::BackgroundEnded { id: "t1".into() }))]
#[case::failed(serde_json::json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "t1", "state": "failed" }), Some(SessionEvent::BackgroundEnded { id: "t1".into() }))]
#[case::stopped(serde_json::json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "t1", "state": "stopped" }), Some(SessionEvent::BackgroundEnded { id: "t1".into() }))]
#[case::without_an_id(serde_json::json!({ "sessionUpdate": "async_task_spawned", "name": "Bash" }), None)]
#[case::another_extension(serde_json::json!({ "sessionUpdate": "subagent_spawned", "asyncTaskId": "t1" }), None)]
fn a_relay_reads_background_work(
    #[case] update: serde_json::Value,
    #[case] expected: Option<SessionEvent>,
) {
    let params = serde_json::json!({ "sessionId": "s1", "update": update });
    assert_eq!(update_event(&params), expected);
}

#[test]
fn asks_to_be_told_of_background_work() {
    assert_eq!(
        serde_json::Value::Object(background_capability()),
        serde_json::json!({ "jetbrains": { "air": { "version": 1, "capabilities": ["asyncTasks"] } } })
    );
}

#[rstest::rstest]
#[case::ended(
    serde_json::json!({ "result": { "stopReason": "end_turn", "usage": { "totalTokens": 3, "inputTokens": 2, "outputTokens": 1 } } }),
    SessionEvent::TurnEnded {
        stop_reason: "end_turn".into(),
        tokens: Some(TokenUsage { total: 3, input: 2, output: 1, ..TokenUsage::default() }),
    },
)]
#[case::failed(
    serde_json::json!({ "error": { "code": -32603, "message": "boom" } }),
    SessionEvent::PromptFailed { message: "boom".into() },
)]
fn a_relay_reads_the_end_of_a_turn(
    #[case] response: serde_json::Value,
    #[case] expected: SessionEvent,
) {
    assert_eq!(turn_end_event(&response), expected);
}

#[test]
fn a_relay_reads_the_settings() {
    let options = serde_json::json!([{
        "id": "model", "name": "Model", "category": "model", "type": "select",
        "currentValue": "opus", "options": [{ "value": "opus", "name": "Opus" }]
    }]);
    let Some(SessionEvent::ConfigChanged { options }) = config_event(&options) else {
        panic!("no settings");
    };
    assert_eq!(options[0].category.as_deref(), Some("model"));
}

fn signing_in(auth: Option<&str>) -> Harness {
    let caps = Caps {
        auth: true,
        ..Caps::default()
    };
    Harness::spawn_signing_in(caps, None, false, None, auth)
}

const NO_KEY: &str = "Internal error: \"no key set\"";

#[tokio::test]
async fn signs_in_with_the_configured_method_without_asking() {
    let mut harness = signing_in(Some("login"));
    assert_eq!(
        harness.until_ready().await,
        vec![ready(SESSION, RestoreOutcome::Fresh)]
    );
}

#[rstest::rstest]
#[case::nothing_configured(None, None)]
#[case::not_offered(Some("sso"), Some("the agent does not offer the sign-in `sso`"))]
#[case::failing(Some("key"), Some(NO_KEY))]
#[tokio::test]
async fn asks_how_to_sign_in(#[case] auth: Option<&str>, #[case] error: Option<&str>) {
    let mut harness = signing_in(auth);
    assert_eq!(
        harness.next().await,
        SessionEvent::AuthRequired {
            methods: mock_auth_choices(),
            error: error.map(str::to_owned),
        }
    );
    // Nothing is created while the user decides, and a method the agent did
    // not offer is not passed on.
    assert!(harness.handle.authenticate("tui"));
    let waiting = tokio::time::timeout(Duration::from_millis(100), harness.events.recv()).await;
    assert!(waiting.is_err(), "{waiting:?}");
    assert!(harness.handle.authenticate("login"));
    assert_eq!(
        harness.until_ready().await,
        vec![ready(SESSION, RestoreOutcome::Fresh)]
    );
}

#[tokio::test]
async fn asks_again_when_the_chosen_sign_in_fails() {
    let mut harness = signing_in(None);
    assert!(matches!(
        harness.next().await,
        SessionEvent::AuthRequired { error: None, .. }
    ));
    assert!(harness.handle.authenticate("key"));
    assert_eq!(
        harness.next().await,
        SessionEvent::AuthRequired {
            methods: mock_auth_choices(),
            error: Some(NO_KEY.into()),
        }
    );
    assert!(harness.handle.authenticate("login"));
    assert_eq!(
        harness.until_ready().await,
        vec![ready(SESSION, RestoreOutcome::Fresh)]
    );
}

#[tokio::test]
async fn dropping_the_handle_while_signing_in_ends_without_a_session() {
    let Harness {
        handle, mut events, ..
    } = signing_in(None);
    assert!(matches!(
        events.recv().await,
        Some(SessionEvent::AuthRequired { .. })
    ));
    drop(handle);
    let closed = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
    assert_eq!(
        closed.ok().flatten(),
        Some(SessionEvent::Closed { error: None })
    );
}
