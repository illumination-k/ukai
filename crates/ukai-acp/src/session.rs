//! One ACP session, driven from a background task.
//!
//! The UI talks to a session through two channels: [`SessionCommand`]s go in
//! through a [`SessionHandle`], [`SessionEvent`]s come out. Neither side sees
//! ACP schema types, so protocol changes stop at this module.
//!
//! Everything the agent sends is handled by connection-level callbacks that
//! only translate and forward, so the SDK's dispatch loop is never held
//! waiting on the user. A permission request parks its responder with the
//! command loop until the user answers.

use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    AuthMethod, AuthenticateRequest, BooleanConfigOptionCapabilities, ClientCapabilities,
    ClientSessionCapabilities, FileSystemCapabilities, Implementation, InitializeRequest,
    InitializeResponse, LoadSessionRequest, NewSessionRequest, ReadTextFileRequest,
    ReadTextFileResponse, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionRequest, SessionConfigOption, SessionConfigOptionsCapabilities, SessionId,
    WriteTextFileRequest, WriteTextFileResponse,
};
use agent_client_protocol::{Agent, Client, ConnectTo, ConnectionTo, Responder, UntypedMessage};
use tokio::sync::mpsc;

use crate::Transport;
use crate::fs::FsRoot;
use crate::reconnect::{Next, Reconnect, ReconnectPolicy};
use crate::updates::UpdateCheck;

mod event;
mod serve;
mod translate;

pub use event::*;
use serve::serve;
pub use translate::{background_capability, config_event, turn_end_event, update_event};
use translate::{config_options, serde_label, translate_extension, translate_params};

#[derive(Debug)]
enum SessionCommand {
    Prompt(Prompt),
    Steer(Prompt),
    Cancel,
    ResolvePermission {
        id: PermissionId,
        option: Option<String>,
    },
    SetConfig {
        id: String,
        value: ConfigInput,
    },
    ListSessions,
    Proceed,
    Authenticate {
        method: String,
    },
}

impl SessionCommand {
    /// Whether the command needs a connection to the agent. Those that do
    /// not mean nothing while detached: no turn runs and nothing is asked.
    fn needs_agent(&self) -> bool {
        match self {
            Self::Prompt(_) | Self::Steer(_) | Self::SetConfig { .. } | Self::ListSessions => true,
            Self::Cancel
            | Self::ResolvePermission { .. }
            | Self::Proceed
            | Self::Authenticate { .. } => false,
        }
    }
}

/// Sends commands to a running session. Dropping every handle ends it.
#[derive(Debug, Clone)]
pub struct SessionHandle {
    commands: mpsc::UnboundedSender<SessionCommand>,
}

impl SessionHandle {
    /// Returns `false` when the session has already ended.
    pub fn prompt(&self, prompt: impl Into<Prompt>) -> bool {
        self.send(SessionCommand::Prompt(prompt.into()))
    }

    /// Add `prompt` to the running turn; needs [`PromptCaps::steering`]. When
    /// the turn has ended by the time the agent sees it, it is sent as a new
    /// turn, announced with [`SessionEvent::TurnRunning`].
    pub fn steer(&self, prompt: impl Into<Prompt>) -> bool {
        self.send(SessionCommand::Steer(prompt.into()))
    }

    /// Cancel the running turn; pending permission requests are answered as cancelled.
    pub fn cancel(&self) -> bool {
        self.send(SessionCommand::Cancel)
    }

    /// Answer a [`SessionEvent::PermissionRequested`]; `None` declines without choosing.
    pub fn resolve_permission(&self, id: PermissionId, option: Option<String>) -> bool {
        self.send(SessionCommand::ResolvePermission { id, option })
    }

    /// Change one of the agent's [`ConfigOption`]s. The result arrives as
    /// [`SessionEvent::ConfigChanged`] or [`SessionEvent::ConfigFailed`].
    pub fn set_config(&self, id: impl Into<String>, value: ConfigInput) -> bool {
        self.send(SessionCommand::SetConfig {
            id: id.into(),
            value,
        })
    }

    /// Ask for the sessions the agent keeps for this working directory; needs
    /// `list_sessions` in [`SessionEvent::Ready`]. The result arrives as
    /// [`SessionEvent::Sessions`] or [`SessionEvent::SessionsFailed`].
    pub fn list_sessions(&self) -> bool {
        self.send(SessionCommand::ListSessions)
    }

    /// Create the session despite a [`SessionEvent::UpdateAvailable`].
    pub fn proceed(&self) -> bool {
        self.send(SessionCommand::Proceed)
    }

    /// Sign in with one of the methods a [`SessionEvent::AuthRequired`]
    /// offered; setup then goes on, or asks again.
    pub fn authenticate(&self, method: impl Into<String>) -> bool {
        self.send(SessionCommand::Authenticate {
            method: method.into(),
        })
    }

    fn send(&self, command: SessionCommand) -> bool {
        self.commands.send(command).is_ok()
    }
}

#[derive(Debug, Clone)]
pub struct SessionOptions {
    /// Working directory announced in `session/new`.
    pub cwd: PathBuf,
    /// Where `fs/*` requests are allowed to read and write; `None` does not
    /// offer `fs/*` at all, for agents that are not on this machine's files.
    pub fs_root: Option<FsRoot>,
    /// Session id from an earlier [`SessionEvent::Ready`] to continue instead
    /// of starting a new session.
    pub restore: Option<String>,
    /// Look up the agent's latest release before a new session (never a
    /// restored one, which may be in use elsewhere) and ask first when it
    /// is behind.
    pub update_check: Option<UpdateCheck>,
    /// The `authMethods` id to sign in with when the agent asks for it
    /// (`auth_required`), without asking the user; when the agent does not
    /// offer it, or it fails, the user is asked
    /// ([`SessionEvent::AuthRequired`]).
    pub auth: Option<String>,
}

/// Start a session on the current tokio runtime.
///
/// A remote agent's dropped connection does not end the session: it is
/// reconnected and the session loaded again, as [`crate::reconnect`]
/// describes, when the agent can load sessions. A local agent's process
/// ending does end it, since whatever turn it ran ended with it.
pub fn spawn_session(
    transport: Transport,
    options: SessionOptions,
) -> (SessionHandle, SessionEvents) {
    spawn_session_with(transport, options, ReconnectPolicy::default())
}

/// [`spawn_session`], reconnecting a remote agent as `policy` says;
/// [`ReconnectPolicy::NEVER`] ends the session with its first connection.
pub fn spawn_session_with(
    transport: Transport,
    options: SessionOptions,
    policy: ReconnectPolicy,
) -> (SessionHandle, SessionEvents) {
    match transport {
        Transport::Remote(client) => {
            // Each clone opens a connection of its own over the shared pool.
            let redial = client.clone();
            spawn_on(
                client,
                Some(Box::new(move || redial.clone())),
                policy,
                options,
            )
        }
        Transport::Local(agent) => spawn_on(agent, None, ReconnectPolicy::NEVER, options),
    }
}

/// Makes a new connection to the agent the session's first one reached.
pub(crate) type Redial<T> = Box<dyn FnMut() -> T + Send>;

/// [`spawn_session`] over any ACP transport; tests use an in-memory channel.
pub(crate) fn spawn_on<T: ConnectTo<Client> + Send + 'static>(
    transport: T,
    redial: Option<Redial<T>>,
    policy: ReconnectPolicy,
    options: SessionOptions,
) -> (SessionHandle, SessionEvents) {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let events = Events::new(event_tx.clone());
        let result = run_session(transport, redial, policy, options, events, command_rx).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "session ended with an error");
        }
        let _ = event_tx.send(SessionEvent::Closed {
            error: result.err().map(|error| error.to_string()),
        });
    });
    (
        SessionHandle {
            commands: command_tx,
        },
        event_rx,
    )
}

/// Where a session's events go, noting on the way whether a turn is running,
/// which decides how eagerly a dropped connection is reconnected.
#[derive(Debug, Clone)]
struct Events {
    tx: mpsc::UnboundedSender<SessionEvent>,
    running: Arc<AtomicBool>,
}

impl Events {
    fn new(tx: mpsc::UnboundedSender<SessionEvent>) -> Self {
        Self {
            tx,
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    fn send(&self, event: SessionEvent) -> Result<(), mpsc::error::SendError<SessionEvent>> {
        match event {
            SessionEvent::TurnRunning => self.running.store(true, Ordering::SeqCst),
            SessionEvent::TurnEnded { .. } | SessionEvent::PromptFailed { .. } => {
                self.running.store(false, Ordering::SeqCst);
            }
            _ => {}
        }
        self.tx.send(event)
    }

    /// A prompt went out; its turn runs until it is answered.
    fn turn_started(&self) {
        self.running.store(true, Ordering::SeqCst);
    }

    /// Before a connection is set up: whether a turn runs is the agent's to say.
    fn turn_unknown(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

/// How long setup may go without progress: generous enough for `npx` to
/// fetch an adapter on first run. A remote agent that sends `_ukai/progress`
/// or `_ukai/heartbeat` (e.g. while its pod starts) restarts the clock each
/// time.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(120);

/// Progress before the agent is reachable: `{ "message": string }`.
pub const PROGRESS_METHOD: &str = "_ukai/progress";
/// Adds a message to the running turn: `{ "sessionId", "prompt": ContentBlock[],
/// "_meta"? }`, answered with `{ "outcome": "injected" | "promptRequired" }`.
/// An agent that takes it says so with `_meta.steering.supported` in its
/// `initialize` response. This is the steering extension `claude-agent-acp`
/// implements, which Zed uses.
pub const STEER_METHOD: &str = "_session/steering";
/// A session's turn state, after ACP v2's `state_update`:
/// `{ "sessionId", "state": "running" | "idle", "stopReason"? }`.
pub const TURN_STATE_METHOD: &str = "_ukai/turn_state";
/// Work a relay knows a session waits for, which the agent does not report
/// itself (a flow run it started): `{ "sessionId", "id", "title"?, "state":
/// "running" | "ended" }`. Sent on each change and, for what is running, to
/// a client that attaches.
pub const BACKGROUND_METHOD: &str = "_ukai/background";
type Parked = (PermissionId, Responder<RequestPermissionResponse>);

/// What a session carries from one connection to the next.
struct Link {
    cwd: PathBuf,
    fs_root: Option<FsRoot>,
    /// The session to continue on the first connection, from [`SessionOptions::restore`].
    restore: Option<String>,
    update_check: Option<UpdateCheck>,
    /// The method to sign in with when the agent asks: the configured one,
    /// then the one the user chose, so a reconnect does not ask again.
    auth: Option<String>,
    /// Permission ids stay unique across connections.
    next_permission: Arc<AtomicU64>,
    /// The session, once a connection has set it up: later connections load it.
    session: Option<SessionId>,
    /// The agent advertised `loadSession`, so a later connection can pick the
    /// session up with its history.
    can_load: bool,
    /// The current connection got as far as [`SessionEvent::Ready`].
    reached: bool,
    /// Commands that arrived while no connection was up, to run once one is.
    pending: VecDeque<SessionCommand>,
}

/// How one connection ended without an error.
enum Ended {
    /// Every [`SessionHandle`] was dropped: the session is over.
    Handle,
    /// The agent closed the connection.
    Lost,
}

async fn run_session<T: ConnectTo<Client> + 'static>(
    first: T,
    mut redial: Option<Redial<T>>,
    policy: ReconnectPolicy,
    options: SessionOptions,
    events: Events,
    mut commands: mpsc::UnboundedReceiver<SessionCommand>,
) -> Result<(), agent_client_protocol::Error> {
    let SessionOptions {
        cwd,
        fs_root,
        restore,
        update_check,
        auth,
    } = options;
    let mut link = Link {
        cwd,
        fs_root,
        restore,
        update_check,
        auth,
        next_permission: Arc::new(AtomicU64::new(0)),
        session: None,
        can_load: false,
        reached: false,
        pending: VecDeque::new(),
    };
    let mut reconnect = Reconnect::new(policy);
    let mut transport = first;
    loop {
        let error = match connect(transport, &mut link, &events, &mut commands).await {
            Ok(Ended::Handle) => return Ok(()),
            Ok(Ended::Lost) => None,
            Err(error) => Some(error),
        };
        // A session that never came up, or that a new connection could not
        // pick up with its history, ends here as it always has.
        let Some(redial) = redial
            .as_mut()
            .filter(|_| link.session.is_some() && link.can_load)
        else {
            return match error {
                Some(error) => Err(error),
                // The turn is gone with the connection, so say so.
                None if events.running() => Err(agent_client_protocol::util::internal_error(
                    "the agent closed the connection during the turn".to_owned(),
                )),
                None => Ok(()),
            };
        };
        let next = if link.reached {
            reconnect.connected();
            let running = events.running();
            match &error {
                Some(error) => tracing::info!(%error, running, "lost the connection to the agent"),
                None => tracing::info!(running, "the agent closed the connection"),
            }
            reconnect.dropped(running, Instant::now())
        } else {
            if let Some(error) = &error {
                tracing::info!(%error, "could not reconnect to the agent");
            }
            reconnect.failed(Instant::now(), crate::reconnect::spread())
        };
        if let ControlFlow::Break(ended) = wait_to_redial(
            next,
            &mut reconnect,
            &mut link,
            &events,
            &mut commands,
            error,
        )
        .await
        {
            return ended;
        }
        transport = redial();
    }
}

/// Wait until the session should dial the agent again, as `next` and then
/// `reconnect` say, keeping the commands that arrive meanwhile in
/// `link.pending`. `Break` ends the session with its result.
async fn wait_to_redial(
    mut next: Next,
    reconnect: &mut Reconnect,
    link: &mut Link,
    events: &Events,
    commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
    error: Option<agent_client_protocol::Error>,
) -> ControlFlow<Result<(), agent_client_protocol::Error>> {
    loop {
        match next {
            Next::GiveUp { attempts } => {
                for command in link.pending.drain(..) {
                    if matches!(
                        command,
                        SessionCommand::Prompt(_) | SessionCommand::Steer(_)
                    ) {
                        let _ = events.send(SessionEvent::PromptFailed {
                            message: "not sent: the agent could not be reached".to_owned(),
                        });
                    }
                }
                let reason = error.map_or_else(
                    || "the agent closed the connection".to_owned(),
                    |error| error.to_string(),
                );
                return ControlFlow::Break(Err(agent_client_protocol::util::internal_error(
                    format!(
                        "lost the connection and could not reconnect in {attempts} attempts: {reason}"
                    ),
                )));
            }
            Next::WhenNeeded => {
                let _ = events.send(SessionEvent::Detached);
                loop {
                    match commands.recv().await {
                        None => return ControlFlow::Break(Ok(())),
                        Some(command) if command.needs_agent() => {
                            link.pending.push_back(command);
                            break;
                        }
                        // Nothing is running or waiting on an answer.
                        Some(_) => {}
                    }
                }
                next = reconnect.needed(Instant::now());
            }
            Next::Attempt { attempt, after } => {
                let _ = events.send(SessionEvent::Reconnecting { attempt });
                let wake = tokio::time::sleep(after);
                tokio::pin!(wake);
                loop {
                    tokio::select! {
                        () = &mut wake => return ControlFlow::Continue(()),
                        command = commands.recv() => match command {
                            None => return ControlFlow::Break(Ok(())),
                            Some(command) => link.pending.push_back(command),
                        },
                    }
                }
            }
        }
    }
}

/// What a connection's notification handlers and its setup share.
#[derive(Debug)]
struct Handshake {
    /// History is being replayed by `session/load`.
    replaying: AtomicBool,
    /// When setup last showed it is moving, for [`progressing`].
    last_progress: Mutex<Instant>,
    /// [`SessionEvent::Ready`] has been sent. A reattached session's turn
    /// state can arrive before the load response completes setup; it is held
    /// until then so the UI sees them in order.
    ready: AtomicBool,
    /// The turn state that arrived before `Ready`.
    running_before_ready: AtomicBool,
}

impl Handshake {
    fn new() -> Self {
        Self {
            replaying: AtomicBool::new(false),
            last_progress: Mutex::new(Instant::now()),
            ready: AtomicBool::new(false),
            running_before_ready: AtomicBool::new(false),
        }
    }

    fn progressed(&self) {
        if let Ok(mut last) = self.last_progress.lock() {
            *last = Instant::now();
        }
    }
}

/// Run the session over one connection: set it up (or load it again), then
/// pass commands and events until the connection or the handle goes.
async fn connect<T: ConnectTo<Client> + 'static>(
    transport: T,
    link: &mut Link,
    events: &Events,
    commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
) -> Result<Ended, agent_client_protocol::Error> {
    link.reached = false;
    let (park_tx, park_rx) = mpsc::unbounded_channel::<Parked>();
    let next_permission = link.next_permission.clone();
    let fs_root = link.fs_root.clone();
    let handshake = Arc::new(Handshake::new());

    Client
        .builder()
        .name("ukai")
        // Untyped, so that a `session/update` the schema does not know (the
        // agent's background work) is read rather than refused.
        .on_receive_notification(
            {
                let events = events.clone();
                let handshake = handshake.clone();
                async move |message: UntypedMessage, _cx| {
                    if message.method() == "session/update" {
                        let replaying = handshake.replaying.load(Ordering::SeqCst);
                        if let Some(event) = translate_params(message.params(), replaying) {
                            let _ = events.send(event);
                        }
                    } else {
                        on_extension(&message, &handshake, &events);
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            {
                let events = events.clone();
                async move |request: RequestPermissionRequest, responder, _cx| {
                    let id = next_permission.fetch_add(1, Ordering::Relaxed);
                    let _ = events.send(permission_requested(id, request));
                    // If the command loop is gone the responder drops unanswered,
                    // which is fine: the connection is closing anyway.
                    let _ = park_tx.send((id, responder));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let fs_root = fs_root.clone();
                async move |request: ReadTextFileRequest, responder, _cx| {
                    let Some(fs_root) = &fs_root else {
                        return responder
                            .respond_with_error(agent_client_protocol::Error::method_not_found());
                    };
                    match fs_root.read(&request.path, request.line, request.limit) {
                        Ok(content) => responder.respond(ReadTextFileResponse::new(content)),
                        Err(error) => responder.respond_with_error(fs_error(&error)),
                    }
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let events = events.clone();
                let fs_root = fs_root.clone();
                async move |request: WriteTextFileRequest, responder, _cx| {
                    let Some(fs_root) = &fs_root else {
                        return responder
                            .respond_with_error(agent_client_protocol::Error::method_not_found());
                    };
                    match fs_root.write(&request.path, &request.content) {
                        Ok(path) => {
                            let _ = events.send(SessionEvent::FileWritten { path });
                            responder.respond(WriteTextFileResponse::new())
                        }
                        Err(error) => responder.respond_with_error(fs_error(&error)),
                    }
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(transport, async |cx: ConnectionTo<Agent>| {
            let restore = match &link.session {
                Some(session) => Some(session.0.to_string()),
                None => link.restore.clone(),
            };
            let init =
                progressing(&handshake.last_progress, initialize(&cx, fs_root.is_some())).await?;
            if restore.is_none()
                && let Some(ended) =
                    offer_update(&cx, &init, link.update_check.as_ref(), events, commands).await
            {
                return Ok(ended);
            }
            // The time spent deciding is not the agent's.
            handshake.progressed();
            link.can_load = init.agent_capabilities.load_session;
            let opened = loop {
                let opened = progressing(
                    &handshake.last_progress,
                    open_session(&cx, restore.as_deref(), &init, &link.cwd, &handshake),
                )
                .await;
                match opened {
                    Err(error) if error.code == agent_client_protocol::ErrorCode::AuthRequired => {
                        if let Some(ended) =
                            sign_in(&cx, &init, error, link, &handshake, events, commands).await?
                        {
                            return Ok(ended);
                        }
                    }
                    opened => break opened?,
                }
            };
            let (session_id, restore, config) = opened;
            // A turn that ran before the connection dropped may have ended
            // since; the agent says when one is still running.
            events.turn_unknown();
            link.session = Some(session_id.clone());
            link.reached = true;
            let _ = events.send(ready(init, &session_id, restore, config));
            handshake.ready.store(true, Ordering::SeqCst);
            if handshake.running_before_ready.load(Ordering::SeqCst) {
                let _ = events.send(SessionEvent::TurnRunning);
            }
            serve(&cx, &session_id, link, events, commands, park_rx).await
        })
        .await
}

/// Handle one of ukai's own notifications (progress, heartbeats, turn state).
fn on_extension(message: &UntypedMessage, handshake: &Handshake, events: &Events) {
    // Any of them shows that setup is still moving.
    if message.method().starts_with("_ukai/") {
        handshake.progressed();
    }
    match translate_extension(message) {
        Some(event @ (SessionEvent::TurnRunning | SessionEvent::TurnEnded { .. }))
            if !handshake.ready.load(Ordering::SeqCst) =>
        {
            let running = matches!(event, SessionEvent::TurnRunning);
            handshake
                .running_before_ready
                .store(running, Ordering::SeqCst);
        }
        Some(event) => {
            let _ = events.send(event);
        }
        None => {}
    }
}

/// What the UI is told of a permission request it is to answer as `id`.
fn permission_requested(id: PermissionId, request: RequestPermissionRequest) -> SessionEvent {
    let tool_call = request.tool_call.tool_call_id.0.to_string();
    let kind = request.tool_call.fields.kind.as_ref().map(serde_label);
    let title = request
        .tool_call
        .fields
        .title
        .unwrap_or_else(|| tool_call.clone());
    let options = request
        .options
        .into_iter()
        .map(|option| PermissionChoice {
            id: option.option_id.0.to_string(),
            name: option.name,
            kind: serde_label(&option.kind),
        })
        .collect();
    SessionEvent::PermissionRequested {
        id,
        tool_call,
        title,
        kind,
        options,
    }
}

/// `initialize`, offering `fs/*` when the session has a root for it.
async fn initialize(
    cx: &ConnectionTo<Agent>,
    offer_fs: bool,
) -> Result<InitializeResponse, agent_client_protocol::Error> {
    let capabilities = ClientCapabilities::new()
        .fs(FileSystemCapabilities::new()
            .read_text_file(offer_fs)
            .write_text_file(offer_fs))
        .session(ClientSessionCapabilities::new().config_options(
            SessionConfigOptionsCapabilities::new().boolean(BooleanConfigOptionCapabilities::new()),
        ))
        .meta(background_capability());
    cx.send_request(
        InitializeRequest::new(ProtocolVersion::V1)
            .client_capabilities(capabilities)
            .client_info(Implementation::new("ukai", env!("CARGO_PKG_VERSION"))),
    )
    .block_task()
    .await
}

/// Before a new session is created, tell the UI when the agent is behind its
/// latest release and wait for [`SessionCommand::Proceed`]. `Some` when the
/// handle or the connection went meanwhile.
async fn offer_update(
    cx: &ConnectionTo<Agent>,
    init: &InitializeResponse,
    update_check: Option<&UpdateCheck>,
    events: &Events,
    commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
) -> Option<Ended> {
    let (check, info) = update_check.zip(init.agent_info.as_ref())?;
    let update = check.check(&info.name, &info.version).await?;
    if check.missed(&update) {
        let _ = events.send(SessionEvent::UpdateMissed(update));
        return None;
    }
    let _ = events.send(SessionEvent::UpdateAvailable(update));
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                None => return Some(Ended::Handle),
                Some(SessionCommand::Proceed) => return None,
                // Nothing else means anything before the session exists.
                Some(_) => {}
            },
            () = cx.incoming_closed() => return Some(Ended::Lost),
        }
    }
}

/// The ways to sign in that ukai can use: those the agent handles itself.
/// `terminal` ones are not offered, as ukai does not say it can run them.
fn auth_choices(init: &InitializeResponse) -> Vec<AuthChoice> {
    init.auth_methods
        .iter()
        .filter_map(|method| match method {
            AuthMethod::Agent(method) => Some(AuthChoice {
                id: method.id.0.to_string(),
                name: method.name.clone(),
                description: method.description.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// Answer the agent's `auth_required`: sign in with `link.auth` when the
/// agent offers it, else ask the user which way to and sign in with that.
/// `Ok(None)` once signed in, for setup to go on; `Ok(Some)` when the handle
/// or the connection went meanwhile; `Err` when there is no way to sign in.
async fn sign_in(
    cx: &ConnectionTo<Agent>,
    init: &InitializeResponse,
    required: agent_client_protocol::Error,
    link: &mut Link,
    handshake: &Handshake,
    events: &Events,
    commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
) -> Result<Option<Ended>, agent_client_protocol::Error> {
    let methods = auth_choices(init);
    if methods.is_empty() {
        return Err(required.data(
            "the agent needs a sign-in and offers no way to do it from ukai; sign in with the \
             agent's own CLI first",
        ));
    }
    let offered = |id: &str| methods.iter().any(|method| method.id == id);
    let mut error = None;
    // Tried once per `auth_required`, so a method the agent accepts and still
    // refuses sessions with asks the user rather than going round.
    let mut method = match link.auth.take() {
        Some(id) if offered(&id) => Some(id),
        Some(id) => {
            error = Some(format!("the agent does not offer the sign-in `{id}`"));
            None
        }
        None => None,
    };
    loop {
        let id = match method.take() {
            Some(id) => id,
            None => {
                let _ = events.send(SessionEvent::AuthRequired {
                    methods: methods.clone(),
                    error: error.take(),
                });
                loop {
                    tokio::select! {
                        command = commands.recv() => match command {
                            None => return Ok(Some(Ended::Handle)),
                            Some(SessionCommand::Authenticate { method }) if offered(&method) => {
                                break method;
                            }
                            // Nothing else means anything before the session exists.
                            Some(_) => {}
                        },
                        () = cx.incoming_closed() => return Ok(Some(Ended::Lost)),
                    }
                }
            }
        };
        // The time spent choosing is not the agent's.
        handshake.progressed();
        let signed_in = progressing(
            &handshake.last_progress,
            cx.send_request(AuthenticateRequest::new(id.clone()))
                .block_task(),
        )
        .await;
        match signed_in {
            Ok(_) => {
                link.auth = Some(id);
                return Ok(None);
            }
            Err(failed) => {
                tracing::info!(method = %id, error = %failed, "sign-in failed");
                error = Some(failed.to_string());
            }
        }
    }
}

/// The session a connection serves, how `restore` went, and its settings.
type Opened = (SessionId, RestoreOutcome, Option<Vec<SessionConfigOption>>);

/// Load or resume `restore` when the agent can, else start a new session.
async fn open_session(
    cx: &ConnectionTo<Agent>,
    restore: Option<&str>,
    init: &InitializeResponse,
    cwd: &std::path::Path,
    handshake: &Handshake,
) -> Result<Opened, agent_client_protocol::Error> {
    let capabilities = &init.agent_capabilities;
    let restored = match restore {
        Some(id) if capabilities.load_session => {
            // History arrives as session/update notifications before
            // the response; user turns are only forwarded meanwhile.
            handshake.replaying.store(true, Ordering::SeqCst);
            let loaded = cx
                .send_request(LoadSessionRequest::new(id.to_owned(), cwd.to_owned()))
                .block_task()
                .await;
            handshake.replaying.store(false, Ordering::SeqCst);
            Some(loaded.map(|loaded| {
                (
                    SessionId::new(id.to_owned()),
                    RestoreOutcome::Replayed,
                    loaded.config_options,
                )
            }))
        }
        Some(id) if capabilities.session_capabilities.resume.is_some() => Some(
            cx.send_request(ResumeSessionRequest::new(id.to_owned(), cwd.to_owned()))
                .block_task()
                .await
                .map(|resumed| {
                    (
                        SessionId::new(id.to_owned()),
                        RestoreOutcome::Resumed,
                        resumed.config_options,
                    )
                }),
        ),
        _ => None,
    };
    let outcome = match restored {
        Some(Ok(restored)) => return Ok(restored),
        // The agent no longer keeps it, e.g. its pod's disk is new.
        Some(Err(e)) if e.code == agent_client_protocol::ErrorCode::ResourceNotFound => {
            RestoreOutcome::Missing
        }
        Some(Err(e)) => return Err(e),
        None if restore.is_some() => RestoreOutcome::Unsupported,
        None => RestoreOutcome::Fresh,
    };
    let session = cx
        .send_request(NewSessionRequest::new(cwd.to_owned()))
        .block_task()
        .await?;
    Ok((session.session_id, outcome, session.config_options))
}

/// [`SessionEvent::Ready`] for the session a connection set up.
fn ready(
    init: InitializeResponse,
    session_id: &SessionId,
    restore: RestoreOutcome,
    config: Option<Vec<SessionConfigOption>>,
) -> SessionEvent {
    let capabilities = init.agent_capabilities;
    let prompt = capabilities.prompt_capabilities;
    SessionEvent::Ready {
        agent: init.agent_info.map(|info| info.title.unwrap_or(info.name)),
        session_id: session_id.0.to_string(),
        restore,
        prompt: PromptCaps {
            image: prompt.image,
            embedded_context: prompt.embedded_context,
            steering: init
                .meta
                .as_ref()
                .and_then(|meta| meta.get("steering")?.get("supported")?.as_bool())
                .unwrap_or(false),
        },
        config: config_options(config.unwrap_or_default()),
        list_sessions: capabilities.session_capabilities.list.is_some(),
    }
}

/// `work`, unless the agent stalls first. An agent that never answers (e.g.
/// stuck on expired credentials) would otherwise leave the pane connecting
/// forever.
async fn progressing<T>(
    last_progress: &Mutex<Instant>,
    work: impl Future<Output = Result<T, agent_client_protocol::Error>>,
) -> Result<T, agent_client_protocol::Error> {
    tokio::select! {
        result = work => result,
        () = stalled(last_progress) => Err(agent_client_protocol::util::internal_error(format!(
            "agent made no progress on initialize and session setup for {}s",
            HANDSHAKE_TIMEOUT.as_secs()
        ))),
    }
}

/// Resolves once [`HANDSHAKE_TIMEOUT`] has passed since `last_progress`,
/// which progress notifications keep moving forward.
async fn stalled(last_progress: &Mutex<Instant>) {
    loop {
        let deadline = last_progress
            .lock()
            .map_or_else(|_| Instant::now(), |last| *last + HANDSHAKE_TIMEOUT);
        if deadline <= Instant::now() {
            return;
        }
        tokio::time::sleep_until(deadline.into()).await;
    }
}

fn fs_error(error: &crate::fs::FsError) -> agent_client_protocol::Error {
    agent_client_protocol::Error::invalid_params().data(error.to_string())
}

#[cfg(test)]
mod tests;
