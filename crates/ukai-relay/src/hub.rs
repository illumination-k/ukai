//! The relay's state machine: one agent connection shared by any number of
//! client connections that come and go, over plain JSON-RPC values.
//!
//! ACP's remote transport expects a session to outlive the connection that
//! made it: a client reconnects with a new `initialize` and `session/load`
//! (RFD "Streamable HTTP & WebSocket Transport"). A stdio agent cannot do that
//! by itself, so the hub does it in front of one:
//!
//! - It initializes the agent once and answers every client's `initialize`
//!   from that response, advertising `loadSession`.
//! - It records each session's `session/update` notifications, plus the user
//!   turns it forwards (and the messages steered into a running turn), and answers `session/load` for a known session by
//!   replaying them, so the history includes what happened while no client
//!   was connected.
//! - A prompt turn keeps running without a client. Whoever is attached when
//!   it ends hears `_ukai/turn_state` (shaped after ACP v2's `state_update`);
//!   a client attaching mid-turn hears `running` first.
//! - Agent requests, such as permission prompts, wait for a client and are
//!   sent again to each client that attaches until one answers.
//! - A client's `cwd` names a directory on its own machine, not the agent's,
//!   so session setup is pointed at the relay's working directory instead,
//!   and given the relay's own MCP servers (see [`crate::mcp`]) next to the
//!   client's. Each setup gives those servers a key of their own
//!   ([`SESSION_KEY_ENV`]), and once the agent answers, the hub says which
//!   session the key is ([`Output::SessionKey`]): a server is started before
//!   the agent names the session it serves, and this is how it learns it.
//!
//! - What a session left running outside its turns is kept, for a session
//!   between turns to be told from one that has finished: the agent's
//!   background tasks, which the hub asks the agent to report
//!   ([`ukai_acp::background_capability`]) and reads as they pass, and the
//!   flow runs the session waits for ([`Hub::await_flows`]), which it tells
//!   the attached client itself ([`BACKGROUND`]).
//!
//! - A secretary (see "秘書" in `docs/design.md`) reads the sessions through
//!   [`Hub::sessions`] and [`Hub::transcript`], and sends a prompt with no
//!   connection of its own ([`Hub::prompt_unattached`],
//!   [`Hub::start_unattached`]): attaching would take the session from the
//!   user's pane. The attached client hears the prompt and the turn as if
//!   it had sent it.
//!
//! Every input returns the messages to send; nothing here does I/O.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};
use ukai_acp::{BackgroundKind, SessionEvent, config_event, turn_end_event, update_event};
use ukai_domain::secretary::{Entry, SessionSummary};

/// A client connection, numbered by the caller.
pub type ConnId = u64;

/// The connection a prompt with no client comes from: never connected, so
/// nothing is sent to it. Callers number their connections from 1.
pub const UNATTACHED: ConnId = 0;

/// Notification the relay sends about a session's prompt turn.
pub const TURN_STATE: &str = "_ukai/turn_state";

/// Notification the relay sends about a flow run a session waits for.
pub const BACKGROUND: &str = ukai_acp::BACKGROUND_METHOD;

/// The environment variable that gives the relay's MCP servers of one
/// session setup their key; [`Output::SessionKey`] says which session it is.
pub const SESSION_KEY_ENV: &str = "UKAI_SESSION_KEY";

#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Agent(Value),
    Client(ConnId, Value),
    /// A session's prompt turn finished, whoever was connected: a point to
    /// snapshot the work.
    TurnEnded(String),
    /// The relay's MCP servers given `key` serve `session`.
    SessionKey {
        key: String,
        session: String,
    },
    /// What `session`'s messages say happened, for measuring its turns
    /// ([`ukai_acp::metrics`]): whoever is connected, as a client would hear it.
    Metered {
        session: String,
        event: SessionEvent,
    },
    /// The session [`Hub::start_unattached`] asked for with `ticket` was
    /// set up (its id) or refused (why).
    Started {
        ticket: u64,
        outcome: Result<String, String>,
    },
}

/// Why [`Hub::prompt_unattached`] sent nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptRefused {
    /// The relay does not know the session (or is still loading it).
    Unknown,
    /// Its turn is running.
    Running,
}

/// What a request the relay sent to the agent was for.
#[derive(Debug)]
enum Origin {
    Initialize,
    Client {
        conn: ConnId,
        id: Value,
        method: String,
        session: Option<String>,
    },
}

#[derive(Debug, Default)]
struct Session {
    /// The `session/new` (or first `session/load`) result, returned again to
    /// later `session/load`s.
    setup: Value,
    history: Vec<Value>,
    attached: Option<ConnId>,
    /// The relay's id for the running `session/prompt`.
    turn: Option<u64>,
    /// Agent requests not answered yet, by the agent's id (as JSON text).
    pending: BTreeMap<String, Pending>,
    /// Set until the agent answers a forwarded `session/load`: the session is
    /// not known to the relay yet, and the replay is being recorded.
    loading: bool,
    /// How the last turn ended.
    stop_reason: Option<String>,
    /// When it was last prompted, in Unix seconds.
    prompted: Option<i64>,
    /// What the agent says it goes on with outside a prompt turn, by id.
    background: BTreeMap<String, BackgroundKind>,
}

impl Session {
    /// Keep the settings a later `session/load` answers with current.
    fn set_config(&mut self, options: Value) {
        if let Some(setup) = self.setup.as_object_mut() {
            setup.insert("configOptions".to_owned(), options);
        }
    }

    /// Record the user's message of a `session/prompt` or steer: the agent
    /// does not echo it, but a replay should show it.
    fn record_user_turn(&mut self, message: &Value) {
        self.prompted = Some(now());
        let sid = message
            .pointer("/params/sessionId")
            .cloned()
            .unwrap_or_default();
        let blocks = message
            .pointer("/params/prompt")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.history.extend(blocks.into_iter().map(|content| {
            notification(
                "session/update",
                json!({
                    "sessionId": sid,
                    "update": { "sessionUpdate": "user_message_chunk", "content": content }
                }),
            )
        }));
    }
}

/// Unix seconds, for telling which session was prompted last across the
/// relays of an agent's workspaces.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok())
        .unwrap_or_default()
}

#[derive(Debug)]
struct Pending {
    request: Value,
    /// The id the request carries towards the client it was last sent to.
    sent: Option<(ConnId, u64)>,
}

#[derive(Debug, Default)]
pub struct Hub {
    /// The directory sessions are set up in, whatever `cwd` clients send.
    cwd: Option<String>,
    /// ACP `mcpServers` entries added to every session set up, replacing a
    /// client's entry of the same name.
    mcp_servers: Vec<Value>,
    /// Text appended to the system prompt of every session set up, when
    /// the agent takes a `systemPrompt` (see [`Hub::append_system_prompt`]).
    system_prompt: Option<String>,
    agent_init: Option<Value>,
    waiting_init: Vec<(ConnId, Value)>,
    next_id: u64,
    to_agent: BTreeMap<u64, Origin>,
    /// Client-facing id of a forwarded agent request -> (session, agent id).
    to_client: BTreeMap<u64, (String, String)>,
    sessions: BTreeMap<String, Session>,
    conns: BTreeSet<ConnId>,
    /// Keys handed out so far, for the next to be new.
    keys_given: u64,
    /// Key given to the MCP servers of a setup forwarded to the agent, by
    /// the id of the request, until it answers.
    keys: BTreeMap<u64, String>,
    /// The prompt for each session [`Hub::start_unattached`] is setting up,
    /// by ticket.
    starting: BTreeMap<u64, String>,
    /// Prompts sent unattached so far, for each to have an id of its own.
    unattached_prompts: u64,
    /// The flow runs each session started and waits for the end of.
    flows: BTreeMap<String, BTreeSet<String>>,
}

impl Hub {
    /// A hub and the `initialize` it sends the agent. The relay offers the
    /// agent no client capabilities: `fs/*` and terminals would have to reach
    /// a client that may not be there, and an agent's edits belong in the
    /// checkout it works in. What it writes there is read back over HTTP
    /// instead (see [`crate::reports`]). It does ask to be told of the
    /// agent's background work, as a client that connects itself does. Sessions are set up in `cwd` with
    /// `mcp_servers` added to the client's.
    pub fn new(cwd: Option<String>, mcp_servers: Vec<Value>) -> (Self, Vec<Output>) {
        let mut hub = Self {
            cwd,
            mcp_servers,
            ..Self::default()
        };
        let id = hub.id(Origin::Initialize);
        let initialize = request(
            id,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                    "_meta": ukai_acp::background_capability()
                },
                "clientInfo": { "name": "ukai-relay", "version": env!("CARGO_PKG_VERSION") }
            }),
        );
        (hub, vec![Output::Agent(initialize)])
    }

    /// Whether the agent still has something to do or someone to serve: a
    /// connected client or a running turn.
    /// Append `text` to the system prompt of every session set up from now
    /// on, after any the client sends. Only an agent that advertises
    /// `sessionCapabilities.systemPrompt` is sent it; any other would
    /// refuse the setup.
    pub fn append_system_prompt(&mut self, text: String) {
        self.system_prompt = Some(text);
    }

    pub fn busy(&self) -> bool {
        !self.conns.is_empty() || self.sessions.values().any(|s| s.turn.is_some())
    }

    /// Every session the relay knows, newest id last.
    pub fn sessions(&self) -> Vec<SessionSummary> {
        self.sessions
            .iter()
            .filter(|(_, state)| !state.loading)
            .map(|(id, state)| {
                let (last_prompt, last_reply) = digest::last_prompt_and_reply(&state.history);
                let kinds = |kind| state.background.values().filter(|k| **k == kind).count();
                let flows = self.flows.get(id).map_or(0, BTreeSet::len);
                SessionSummary {
                    id: id.clone(),
                    title: digest::title(&state.history),
                    running: state.turn.is_some() || kinds(BackgroundKind::Turn) > 0,
                    background: u32::try_from(kinds(BackgroundKind::Task) + flows)
                        .unwrap_or(u32::MAX),
                    stop_reason: state.stop_reason.clone(),
                    waiting: !state.pending.is_empty(),
                    last_prompt,
                    last_reply,
                    prompted: state.prompted,
                }
            })
            .collect()
    }

    /// The last `limit` entries of a session's history; `None` for one the
    /// relay does not know.
    pub fn transcript(&self, session: &str, limit: usize) -> Option<Vec<Entry>> {
        let state = self.sessions.get(session).filter(|state| !state.loading)?;
        Some(digest::tail(&state.history, limit))
    }

    /// The flow runs sessions wait for the end of are now `waits`, each a
    /// session and its run. The client attached to a session hears of each
    /// run that joined or left its own.
    pub fn await_flows(&mut self, waits: &[(String, String)]) -> Vec<Output> {
        let mut now: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (session, run) in waits {
            now.entry(session.clone()).or_default().insert(run.clone());
        }
        let before = std::mem::replace(&mut self.flows, now);
        let none = BTreeSet::new();
        let sessions: BTreeSet<&String> = before.keys().chain(self.flows.keys()).collect();
        let mut outputs = Vec::new();
        for session in sessions {
            let Some(conn) = self.sessions.get(session).and_then(|state| state.attached) else {
                continue;
            };
            let was = before.get(session).unwrap_or(&none);
            let is = self.flows.get(session).unwrap_or(&none);
            let ended = was
                .difference(is)
                .map(|run| flow_state(session, run, "ended"));
            let started = is
                .difference(was)
                .map(|run| flow_state(session, run, "running"));
            outputs.extend(
                ended
                    .chain(started)
                    .map(|message| Output::Client(conn, message)),
            );
        }
        outputs
    }

    /// Send `text` as a prompt to `session` with no client of its own. The
    /// attached client, if any, hears it as its own turn.
    pub fn prompt_unattached(
        &mut self,
        session: &str,
        text: &str,
    ) -> Result<Vec<Output>, PromptRefused> {
        let state = self
            .sessions
            .get(session)
            .filter(|state| !state.loading)
            .ok_or(PromptRefused::Unknown)?;
        if state.turn.is_some() {
            return Err(PromptRefused::Running);
        }
        let attached = state.attached;
        self.unattached_prompts += 1;
        let id = json!(format!("unattached-{}", self.unattached_prompts));
        let block = json!({ "type": "text", "text": text });
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": { "sessionId": session, "prompt": [block] }
        });
        let mut outputs = self.client_request(UNATTACHED, id, "session/prompt", message);
        if let Some(conn) = attached {
            outputs.push(Output::Client(
                conn,
                notification(
                    "session/update",
                    json!({
                        "sessionId": session,
                        "update": { "sessionUpdate": "user_message_chunk", "content": block }
                    }),
                ),
            ));
            outputs.push(Output::Client(
                conn,
                turn_state(session, "running", None, None),
            ));
        }
        Ok(outputs)
    }

    /// Set up a session with no client of its own and send it `text`. Its
    /// id, or why there is none, comes as [`Output::Started`] with `ticket`.
    pub fn start_unattached(&mut self, ticket: u64, text: String) -> Vec<Output> {
        if self.agent_init.is_none() {
            return vec![Output::Started {
                ticket,
                outcome: Err("the agent is still starting; try again in a moment".to_owned()),
            }];
        }
        self.starting.insert(ticket, text);
        let message = json!({
            "jsonrpc": "2.0",
            "id": ticket,
            "method": "session/new",
            "params": { "cwd": self.cwd.clone().unwrap_or_else(|| ".".to_owned()), "mcpServers": [] }
        });
        self.client_request(UNATTACHED, json!(ticket), "session/new", message)
    }

    pub fn connect(&mut self, conn: ConnId) {
        self.conns.insert(conn);
    }

    pub fn disconnect(&mut self, conn: ConnId) {
        self.conns.remove(&conn);
        self.waiting_init.retain(|(c, _)| *c != conn);
        for session in self.sessions.values_mut() {
            if session.attached == Some(conn) {
                session.attached = None;
            }
            for pending in session.pending.values_mut() {
                if pending.sent.is_some_and(|(c, _)| c == conn) {
                    pending.sent = None;
                }
            }
        }
        self.to_client.retain(|_, (session, agent_id)| {
            self.sessions
                .get(session)
                .is_some_and(|s| s.pending.get(agent_id).is_some_and(|p| p.sent.is_some()))
        });
    }

    pub fn from_client(&mut self, conn: ConnId, message: Value) -> Vec<Output> {
        match Kind::of(&message) {
            Kind::Request { id, method } => self.client_request(conn, id, &method, message),
            Kind::Notification { .. } => vec![Output::Agent(message)],
            Kind::Response { id } => self.client_response(&id, message),
            Kind::Invalid => Vec::new(),
        }
    }

    pub fn from_agent(&mut self, message: Value) -> Vec<Output> {
        match Kind::of(&message) {
            Kind::Request { id, method } => self.agent_request(&id, &method, message),
            Kind::Notification { method } => self.agent_notification(&method, message),
            Kind::Response { id } => self.agent_response(&id, message),
            Kind::Invalid => Vec::new(),
        }
    }

    fn id(&mut self, origin: Origin) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.to_agent.insert(id, origin);
        id
    }

    fn client_request(
        &mut self,
        conn: ConnId,
        id: Value,
        method: &str,
        mut message: Value,
    ) -> Vec<Output> {
        let session = session_id(&message);
        let key = self.set_up_here(method, &mut message);
        let outputs = self.client_request_set_up(conn, id, method, session, message);
        // A setup forwarded to the agent starts the servers given the key.
        if let (Some(key), [Output::Agent(sent), ..]) = (key, outputs.as_slice())
            && let Some(ours) = sent.get("id").and_then(Value::as_u64)
            && sent.get("method").and_then(Value::as_str) == Some(method)
        {
            self.keys.insert(ours, key);
        }
        outputs
    }

    fn client_request_set_up(
        &mut self,
        conn: ConnId,
        id: Value,
        method: &str,
        session: Option<String>,
        mut message: Value,
    ) -> Vec<Output> {
        match method {
            "initialize" => match &self.agent_init {
                Some(init) => vec![Output::Client(conn, result(id, init.clone()))],
                None => {
                    self.waiting_init.push((conn, id));
                    Vec::new()
                }
            },
            "session/load" | "session/resume" => {
                let Some(session) = session else {
                    return vec![Output::Client(conn, error(id, -32602, "missing sessionId"))];
                };
                if self.sessions.get(&session).is_some_and(|s| !s.loading) {
                    return self.attach(conn, id, &session, method == "session/load");
                }
                // Unknown to the relay (it restarted): let the agent restore it
                // and record its replay as the history.
                let entry = self.sessions.entry(session.clone()).or_default();
                entry.loading = true;
                entry.attached = Some(conn);
                self.forward(conn, id, method, Some(session), message)
            }
            // Joins the running turn; with no turn the agent hands it back and
            // the client sends it as `session/prompt`, recorded then.
            ukai_acp::STEER_METHOD => {
                if let Some(state) = session.as_ref().and_then(|s| self.sessions.get_mut(s))
                    && state.turn.is_some()
                {
                    state.record_user_turn(&message);
                }
                self.forward(conn, id, method, session, message)
            }
            "session/prompt" => {
                if let Some(state) = session.as_ref().and_then(|s| self.sessions.get_mut(s)) {
                    state.record_user_turn(&message);
                }
                let mut outputs = self.forward(conn, id, method, session.clone(), message.take());
                if let (Some(session), Some(Output::Agent(sent))) = (session, outputs.first()) {
                    let turn = sent.get("id").and_then(Value::as_u64);
                    if let Some(state) = self.sessions.get_mut(&session) {
                        state.turn = turn;
                        outputs.push(Output::Metered {
                            session,
                            event: SessionEvent::TurnStarted,
                        });
                    }
                }
                outputs
            }
            _ => self.forward(conn, id, method, session, message),
        }
    }

    /// Point session setup at the relay's directory, MCP servers, and
    /// system prompt, the servers given a new key, which is returned.
    fn set_up_here(&mut self, method: &str, message: &mut Value) -> Option<String> {
        let setup = matches!(method, "session/new" | "session/load" | "session/resume");
        if !setup && method != "session/list" {
            return None;
        }
        let params = message.get_mut("params").and_then(Value::as_object_mut)?;
        if let Some(cwd) = &self.cwd {
            params.insert("cwd".to_owned(), json!(cwd));
        }
        if setup
            && let Some(text) = &self.system_prompt
            && self
                .agent_init
                .as_ref()
                .and_then(|init| {
                    init.pointer("/agentCapabilities/sessionCapabilities/systemPrompt")
                })
                .is_some_and(|caps| !caps.is_null())
        {
            let block = json!({ "type": "text", "text": text });
            match params
                .get_mut("systemPrompt")
                .and_then(|prompt| prompt.get_mut("content"))
                .and_then(Value::as_array_mut)
            {
                Some(content) => content.push(block),
                None => {
                    params.insert(
                        "systemPrompt".to_owned(),
                        json!({ "mode": "append", "content": [block] }),
                    );
                }
            }
        }
        if !setup || self.mcp_servers.is_empty() {
            return None;
        }
        self.keys_given += 1;
        let key = format!("k{}", self.keys_given);
        let servers = params
            .entry("mcpServers")
            .or_insert_with(|| Value::Array(Vec::new()));
        let servers = servers.as_array_mut()?;
        let ours = |server: &Value| {
            self.mcp_servers
                .iter()
                .any(|mine| mine.get("name") == server.get("name"))
        };
        servers.retain(|server| !ours(server));
        servers.extend(self.mcp_servers.iter().cloned().map(|mut server| {
            if let Some(env) = server.get_mut("env").and_then(Value::as_array_mut) {
                env.push(json!({ "name": SESSION_KEY_ENV, "value": key }));
            }
            server
        }));
        Some(key)
    }

    fn forward(
        &mut self,
        conn: ConnId,
        id: Value,
        method: &str,
        session: Option<String>,
        mut message: Value,
    ) -> Vec<Output> {
        let ours = self.id(Origin::Client {
            conn,
            id,
            method: method.to_owned(),
            session,
        });
        set_id(&mut message, json!(ours));
        vec![Output::Agent(message)]
    }

    /// Attach `conn` to a session the relay knows and bring it up to date.
    fn attach(&mut self, conn: ConnId, id: Value, session: &str, replay: bool) -> Vec<Output> {
        let mut outputs = Vec::new();
        let Some(state) = self.sessions.get_mut(session) else {
            return outputs;
        };
        state.attached = Some(conn);
        if replay {
            outputs.extend(
                state
                    .history
                    .iter()
                    .map(|update| Output::Client(conn, update.clone())),
            );
        }
        let mut setup = state.setup.clone();
        if let Some(fields) = setup.as_object_mut() {
            fields.remove("sessionId");
        }
        outputs.push(Output::Client(conn, result(id, setup)));
        if state.turn.is_some() {
            outputs.push(Output::Client(
                conn,
                turn_state(session, "running", None, None),
            ));
        }
        // The replay said what the agent left running; the flows are ours.
        outputs.extend(
            self.flows
                .get(session)
                .into_iter()
                .flatten()
                .map(|run| Output::Client(conn, flow_state(session, run, "running"))),
        );
        let resend: Vec<String> = state.pending.keys().cloned().collect();
        for agent_id in resend {
            outputs.extend(self.send_pending(session, &agent_id, conn));
        }
        outputs
    }

    fn send_pending(&mut self, session: &str, agent_id: &str, conn: ConnId) -> Vec<Output> {
        let ours = self.next_id;
        self.next_id += 1;
        let Some(pending) = self
            .sessions
            .get_mut(session)
            .and_then(|s| s.pending.get_mut(agent_id))
        else {
            return Vec::new();
        };
        if let Some((_, old)) = pending.sent.replace((conn, ours)) {
            self.to_client.remove(&old);
        }
        let mut request = pending.request.clone();
        set_id(&mut request, json!(ours));
        self.to_client
            .insert(ours, (session.to_owned(), agent_id.to_owned()));
        vec![Output::Client(conn, request)]
    }

    fn client_response(&mut self, id: &Value, mut message: Value) -> Vec<Output> {
        let Some(ours) = id.as_u64() else {
            return Vec::new();
        };
        let Some((session, agent_id)) = self.to_client.remove(&ours) else {
            return Vec::new();
        };
        let Some(pending) = self
            .sessions
            .get_mut(&session)
            .and_then(|s| s.pending.remove(&agent_id))
        else {
            return Vec::new();
        };
        set_id(
            &mut message,
            pending.request.get("id").cloned().unwrap_or_default(),
        );
        vec![Output::Agent(message)]
    }

    fn agent_request(&mut self, id: &Value, method: &str, message: Value) -> Vec<Output> {
        let agent_id = id.to_string();
        let Some(session) = session_id(&message).filter(|s| self.sessions.contains_key(s)) else {
            // Nothing the relay offered asks for a request outside a session.
            return vec![Output::Agent(error(id.clone(), -32601, "method not found"))];
        };
        let metered = (method == "session/request_permission").then(|| Output::Metered {
            session: session.clone(),
            event: SessionEvent::PermissionRequested {
                id: 0,
                tool_call: String::new(),
                title: String::new(),
                kind: None,
                options: Vec::new(),
            },
        });
        let attached = self.sessions.get_mut(&session).and_then(|state| {
            state.pending.insert(
                agent_id.clone(),
                Pending {
                    request: message,
                    sent: None,
                },
            );
            state.attached
        });
        let mut outputs: Vec<Output> = metered.into_iter().collect();
        if let Some(conn) = attached {
            outputs.extend(self.send_pending(&session, &agent_id, conn));
        }
        outputs
    }

    fn agent_notification(&mut self, method: &str, message: Value) -> Vec<Output> {
        let session = session_id(&message);
        let event = (method == "session/update")
            .then(|| message.get("params").and_then(update_event))
            .flatten();
        if let Some(state) = session.as_ref().and_then(|s| self.sessions.get_mut(s)) {
            match &event {
                Some(SessionEvent::BackgroundStarted(started)) => {
                    state.background.insert(started.id.clone(), started.kind);
                }
                Some(SessionEvent::BackgroundEnded { id }) => {
                    state.background.remove(id);
                }
                _ => {}
            }
        }
        let metered = session
            .clone()
            .zip(event)
            .map(|(session, event)| Output::Metered { session, event });
        let state = session.as_ref().and_then(|s| self.sessions.get_mut(s));
        match state {
            Some(state) => {
                if method == "session/update" {
                    if let Some(options) = message
                        .pointer("/params/update")
                        .filter(|update| {
                            update.get("sessionUpdate") == Some(&json!("config_option_update"))
                        })
                        .and_then(|update| update.get("configOptions"))
                    {
                        state.set_config(options.clone());
                    }
                    state.history.push(message.clone());
                }
                metered
                    .into_iter()
                    .chain(state.attached.map(|conn| Output::Client(conn, message)))
                    .collect()
            }
            // Not about a known session: everyone connected may care.
            None => self
                .conns
                .iter()
                .map(|conn| Output::Client(*conn, message.clone()))
                .collect(),
        }
    }

    fn agent_response(&mut self, id: &Value, mut message: Value) -> Vec<Output> {
        let Some(origin) = id.as_u64().and_then(|ours| self.to_agent.remove(&ours)) else {
            return Vec::new();
        };
        let key = id.as_u64().and_then(|ours| self.keys.remove(&ours));
        let Origin::Client {
            conn,
            id: client_id,
            method,
            session,
        } = origin
        else {
            return self.agent_initialized(&message);
        };
        set_id(&mut message, client_id);
        let mut outputs = Vec::new();
        let named = message
            .pointer("/result/sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| session.clone().filter(|_| message.get("result").is_some()));
        if let (Some(session), Some(event)) = (
            named.clone(),
            message
                .pointer("/result/configOptions")
                .and_then(config_event),
        ) {
            outputs.push(Output::Metered { session, event });
        }
        if let (Some(key), Some(session)) = (key, named) {
            outputs.push(Output::SessionKey { key, session });
        }
        match (method.as_str(), session) {
            ("session/new", _) if conn == UNATTACHED => {
                self.session_created(conn, &message);
                outputs.extend(self.started(&message));
                return outputs;
            }
            ("session/new", _) => self.session_created(conn, &message),
            ("session/load" | "session/resume", Some(sid)) => self.session_restored(&sid, &message),
            ("session/set_config_option", Some(sid)) => {
                if let (Some(state), Some(options)) = (
                    self.sessions.get_mut(&sid),
                    message.pointer("/result/configOptions"),
                ) {
                    state.set_config(options.clone());
                }
            }
            ("session/prompt", Some(sid)) => {
                outputs.push(Output::Metered {
                    session: sid.clone(),
                    event: turn_end_event(&message),
                });
                outputs.push(Output::TurnEnded(sid.clone()));
                if let Some(state) = self.sessions.get_mut(&sid) {
                    state.stop_reason = message
                        .pointer("/result/stopReason")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| message.get("error").map(|_| "error".to_owned()));
                }
                if let Some(attached) = self.end_turn(&sid, conn) {
                    // The client that asked follows the session no longer;
                    // tell whoever does. The one that asked is answered
                    // below all the same, if it is still connected.
                    let stop = message.pointer("/result/stopReason").cloned();
                    let usage = message.pointer("/result/usage").cloned();
                    outputs.extend(attached.map(|other| {
                        Output::Client(other, turn_state(&sid, "idle", stop.clone(), usage.clone()))
                    }));
                }
            }
            _ => {}
        }
        if self.conns.contains(&conn) {
            outputs.push(Output::Client(conn, message));
        }
        outputs
    }

    /// Remember the agent's `initialize` result and answer the clients that
    /// were waiting for it.
    fn agent_initialized(&mut self, message: &Value) -> Vec<Output> {
        let mut init = message.get("result").cloned().unwrap_or(Value::Null);
        // The relay can replay any session it holds.
        if let Some(caps) = init
            .get_mut("agentCapabilities")
            .and_then(Value::as_object_mut)
        {
            caps.insert("loadSession".to_owned(), json!(true));
        }
        self.agent_init = Some(init.clone());
        std::mem::take(&mut self.waiting_init)
            .into_iter()
            .map(|(conn, id)| Output::Client(conn, result(id, init.clone())))
            .collect()
    }

    fn session_created(&mut self, conn: ConnId, response: &Value) {
        let Some(setup) = response.get("result") else {
            return;
        };
        if let Some(sid) = setup.get("sessionId").and_then(Value::as_str) {
            let session = Session {
                setup: setup.clone(),
                attached: self.conns.contains(&conn).then_some(conn),
                ..Session::default()
            };
            self.sessions.insert(sid.to_owned(), session);
        }
    }

    /// The agent answered a `session/new` from [`Hub::start_unattached`]:
    /// say so, and send the prompt it was set up for.
    fn started(&mut self, response: &Value) -> Vec<Output> {
        let Some(ticket) = response.get("id").and_then(Value::as_u64) else {
            return Vec::new();
        };
        let text = self.starting.remove(&ticket);
        let Some(session) = response
            .pointer("/result/sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            let why = response
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("the agent set up no session");
            return vec![Output::Started {
                ticket,
                outcome: Err(why.to_owned()),
            }];
        };
        let mut outputs = vec![Output::Started {
            ticket,
            outcome: Ok(session.clone()),
        }];
        if let Some(text) = text {
            outputs.extend(self.prompt_unattached(&session, &text).unwrap_or_default());
        }
        outputs
    }

    /// The agent answered a `session/load` or `session/resume` the relay
    /// forwarded: keep the session if it succeeded, forget it otherwise.
    fn session_restored(&mut self, sid: &str, response: &Value) {
        match response.get("result") {
            Some(setup) => {
                if let Some(state) = self.sessions.get_mut(sid) {
                    state.loading = false;
                    state.setup = setup.clone();
                }
            }
            None => {
                self.sessions.remove(sid);
            }
        }
    }

    /// Mark `sid`'s turn finished. `None` when `requester` is still the one
    /// attached (or the session is unknown), so the response goes to it;
    /// otherwise the client attached now, if any.
    fn end_turn(&mut self, sid: &str, requester: ConnId) -> Option<Option<ConnId>> {
        let state = self.sessions.get_mut(sid)?;
        state.turn = None;
        (state.attached != Some(requester)).then_some(state.attached)
    }
}

enum Kind {
    Request { id: Value, method: String },
    Notification { method: String },
    Response { id: Value },
    Invalid,
}

impl Kind {
    fn of(message: &Value) -> Self {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").filter(|id| !id.is_null()).cloned();
        match (method, id) {
            (Some(method), Some(id)) => Self::Request {
                id,
                method: method.to_owned(),
            },
            (Some(method), None) => Self::Notification {
                method: method.to_owned(),
            },
            (None, Some(id)) => Self::Response { id },
            (None, None) => Self::Invalid,
        }
    }
}

fn session_id(message: &Value) -> Option<String> {
    message
        .pointer("/params/sessionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// Set `message`'s JSON-RPC `id`; one that is not an object has none.
fn set_id(message: &mut Value, id: Value) {
    if let Some(fields) = message.as_object_mut() {
        fields.insert("id".to_owned(), id);
    }
}

fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// `usage`: the tokens the turn took, as the agent's `session/prompt` result had them.
fn turn_state(
    session: &str,
    state: &str,
    stop_reason: Option<Value>,
    usage: Option<Value>,
) -> Value {
    let mut params = Map::new();
    params.insert("sessionId".to_owned(), json!(session));
    params.insert("state".to_owned(), json!(state));
    if let Some(stop) = stop_reason {
        params.insert("stopReason".to_owned(), stop);
    }
    if let Some(usage) = usage {
        params.insert("usage".to_owned(), usage);
    }
    notification(TURN_STATE, Value::Object(params))
}

/// What the client attached to `session` is told of the flow `run` it
/// waits for.
fn flow_state(session: &str, run: &str, state: &str) -> Value {
    notification(
        BACKGROUND,
        json!({
            "sessionId": session,
            "id": format!("flow:{run}"),
            "title": format!("flow {run}"),
            "state": state,
        }),
    )
}

mod digest;

#[cfg(test)]
mod tests;
