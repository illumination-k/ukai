//! What a session says and takes: its events and the values they carry,
//! none of them ACP schema types.

use std::path::PathBuf;

use agent_client_protocol::schema::v1::{
    ContentBlock, EmbeddedResource, EmbeddedResourceResource, ImageContent, ResourceLink,
    TextResourceContents,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::sync::mpsc;

use super::translate::data_url;
#[cfg(doc)]
use super::{STEER_METHOD, SessionHandle, SessionOptions};
use crate::updates::Update;
#[cfg(doc)]
use crate::updates::UpdateCheck;

/// The receiving end of a session's events.
pub type SessionEvents = mpsc::UnboundedReceiver<SessionEvent>;

/// Identifies one pending permission request within a session.
pub type PermissionId = u64;

/// A way the agent offers to sign in (an ACP `authMethods` entry it handles
/// itself through `authenticate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthChoice {
    /// What [`SessionHandle::authenticate`] takes.
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

/// Something the agent did, translated for the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// Progress before the agent can be reached, e.g. while its pod starts.
    Preparing { message: String },
    /// The agent is behind its latest release. A new session waits for
    /// [`SessionHandle::proceed`] before it is created; to update instead,
    /// drop the handle and restart the agent.
    UpdateAvailable(Update),
    /// The agent was restarted to reach [`UpdateCheck::expecting`]'s release
    /// and is still behind it, so its command or image fixes the version.
    /// The session starts without asking.
    UpdateMissed(Update),
    /// The agent wants the user signed in before it opens the session, and
    /// [`SessionOptions::auth`] did not settle it. Setup waits for
    /// [`SessionHandle::authenticate`] with one of `methods`; `error` says
    /// why the last attempt, if any, did not do.
    AuthRequired {
        methods: Vec<AuthChoice>,
        error: Option<String>,
    },
    /// `initialize` and session setup succeeded; prompts can be sent.
    Ready {
        agent: Option<String>,
        /// Pass back as [`SessionOptions::restore`] to continue this session later.
        session_id: String,
        restore: RestoreOutcome,
        /// What a prompt may carry besides text.
        prompt: PromptCaps,
        /// Settings the user may change, e.g. model or reasoning effort.
        config: Vec<ConfigOption>,
        /// The agent answers [`SessionHandle::list_sessions`].
        list_sessions: bool,
    },
    /// The sessions the agent keeps for this working directory, from
    /// [`SessionHandle::list_sessions`].
    Sessions { sessions: Vec<PastSession> },
    /// [`SessionHandle::list_sessions`] failed.
    SessionsFailed { message: String },
    /// The agent's settings changed, replacing every earlier [`ConfigOption`].
    ConfigChanged { options: Vec<ConfigOption> },
    /// The agent rejected a [`SessionHandle::set_config`]; nothing changed.
    ConfigFailed { message: String },
    /// A chunk of a user message the agent replays while loading a session.
    UserMessage { text: String },
    /// An image of a user message replayed likewise, as a `data:` URL.
    UserImage { url: String },
    /// A chunk of the agent's reply; consecutive chunks form one message.
    AgentMessage { text: String },
    /// A chunk of the agent's visible reasoning.
    AgentThought { text: String },
    ToolCall {
        id: String,
        title: String,
        kind: String,
        status: ToolStatus,
        /// File changes the call proposes or made.
        diffs: Vec<FileDiff>,
    },
    ToolCallUpdate {
        id: String,
        title: Option<String>,
        status: Option<ToolStatus>,
        /// Replaces the call's diffs when the update carries content.
        diffs: Option<Vec<FileDiff>>,
    },
    /// A message, thought, or tool call of a subagent the agent runs, which
    /// streams alongside the agent's own and those of its other subagents.
    /// `parent` is the id of the tool call that started the subagent.
    Subagent {
        parent: String,
        event: Box<SessionEvent>,
    },
    /// The agent's current plan, replacing any earlier one.
    Plan { entries: Vec<PlanItem> },
    /// Context window use and session cost, replacing any earlier report.
    Usage(Usage),
    /// The slash commands the agent offers, replacing any earlier list. Run
    /// one by sending a prompt that starts with `/name`.
    Commands { commands: Vec<SlashCommand> },
    /// What the agent calls the session, replacing any earlier title; `None`
    /// when it takes the title back.
    Title { title: Option<String> },
    /// Answer with [`SessionHandle::resolve_permission`].
    PermissionRequested {
        id: PermissionId,
        /// The tool call the agent asks about.
        tool_call: String,
        title: String,
        /// The call's ACP `ToolKind` (`read`, `execute`, ...), when the
        /// request says it.
        kind: Option<String>,
        options: Vec<PermissionChoice>,
    },
    /// The agent wrote a file through `fs/write_text_file`.
    FileWritten { path: PathBuf },
    /// A turn the UI did not start with [`SessionHandle::prompt`] is running:
    /// the client reattached to a session whose turn went on while it was
    /// away, or a [`SessionHandle::steer`] found the turn over and started one.
    TurnRunning,
    /// A prompt sent with [`SessionHandle::prompt`] went out: its turn starts.
    TurnStarted,
    /// The prompt turn finished, e.g. with `end_turn` or `cancelled`.
    TurnEnded {
        stop_reason: String,
        /// The tokens the turn took, if the agent says.
        tokens: Option<TokenUsage>,
    },
    /// The agent rejected the prompt; the session is still usable.
    PromptFailed { message: String },
    /// Work that goes on outside a prompt turn began, or one heard of before
    /// is named again. A turn that ends while some is left is not all the
    /// agent has to say.
    BackgroundStarted(Background),
    /// The work [`Self::BackgroundStarted`] named `id` is over.
    BackgroundEnded { id: String },
    /// The agent rejected a [`SessionHandle::steer`]; the turn goes on without it.
    SteerFailed { message: String },
    /// The connection dropped while no turn ran. The session lives on at the
    /// agent and is loaded again over a new connection when a command needs
    /// it; until then nothing is wrong that the user should see.
    Detached,
    /// The connection dropped (or a command needs the agent while
    /// [`Self::Detached`]): attempt `attempt` (1-based) at reaching the
    /// session again starts. Once it does, the agent replays the session's
    /// history, then [`Self::Ready`] with [`RestoreOutcome::Replayed`] and,
    /// if the turn goes on, [`Self::TurnRunning`]. Fold the replay into a
    /// fresh history rather than onto what is shown: it repeats all of it.
    Reconnecting { attempt: u32 },
    /// The connection is gone; no more events follow. A remote session ends
    /// so only once reconnecting has failed (see [`crate::reconnect`]).
    Closed { error: Option<String> },
}

/// How a session came to be, relative to [`SessionOptions::restore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// No restore was asked for; a new session was created.
    Fresh,
    /// `session/load`: the agent replayed the history before `Ready`.
    Replayed,
    /// `session/resume`: the session continues, but its history was not replayed.
    Resumed,
    /// The agent can neither load nor resume, so a new session was created.
    Unsupported,
    /// The agent does not have the session any more, so a new one was created.
    Missing,
}

/// Something a session goes on with while no prompt turn of it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Background {
    /// Tells it apart within the session.
    pub id: String,
    /// What it is, for the user: a command, what a flow run is called.
    pub title: String,
    pub kind: BackgroundKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundKind {
    /// Something left running that the agent hears the end of: a command, a
    /// monitor, a flow run.
    Task,
    /// A turn the agent runs with no prompt, such as to answer a task's
    /// end: it is working, not waiting.
    Turn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

/// A session an agent keeps, as `session/list` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastSession {
    /// Pass as [`SessionOptions::restore`] to continue it.
    pub id: String,
    pub title: Option<String>,
    /// ISO 8601, as the agent sent it.
    pub updated_at: Option<String>,
}

/// Context window use and cumulative cost an agent reports for its session.
#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    /// Tokens currently in context.
    pub used: u64,
    /// The context window, in tokens.
    pub size: u64,
    pub cost: Option<Cost>,
}

/// The tokens an agent reports a turn took, in its `session/prompt` response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub total: u64,
    pub input: u64,
    pub output: u64,
    /// Reasoning tokens, when the agent counts them apart.
    pub thought: Option<u64>,
    pub cached_read: Option<u64>,
    pub cached_write: Option<u64>,
}

impl From<agent_client_protocol::schema::v1::Usage> for TokenUsage {
    fn from(usage: agent_client_protocol::schema::v1::Usage) -> Self {
        Self {
            total: usage.total_tokens,
            input: usage.input_tokens,
            output: usage.output_tokens,
            thought: usage.thought_tokens,
            cached_read: usage.cached_read_tokens,
            cached_write: usage.cached_write_tokens,
        }
    }
}

/// What a turn took, as its metrics record it (`ukai_domain::metrics`).
impl From<TokenUsage> for ukai_domain::metrics::Tokens {
    fn from(usage: TokenUsage) -> Self {
        Self {
            total: usage.total,
            input: usage.input,
            output: usage.output,
            thought: usage.thought,
            cached_read: usage.cached_read,
            cached_write: usage.cached_write,
        }
    }
}

impl From<&Usage> for ukai_domain::metrics::Context {
    fn from(usage: &Usage) -> Self {
        Self {
            used: usage.used,
            size: usage.size,
            cost: usage.cost.as_ref().map(|cost| cost.amount),
            currency: usage.cost.as_ref().map(|cost| cost.currency.clone()),
        }
    }
}

/// Cumulative cost of a session.
#[derive(Debug, Clone, PartialEq)]
pub struct Cost {
    pub amount: f64,
    /// ISO 4217 code, e.g. `USD`.
    pub currency: String,
}

/// A file change a tool call reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Absolute path, as the agent sent it.
    pub path: PathBuf,
    /// `None` for a new file.
    pub old_text: Option<String>,
    pub new_text: String,
}

/// How an agent takes prompts: content types it accepts beyond text and
/// resource links (its `promptCapabilities`), and whether a running turn can
/// be steered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PromptCaps {
    pub image: bool,
    pub embedded_context: bool,
    /// The agent takes [`STEER_METHOD`]: a message sent while a turn runs
    /// joins that turn instead of stopping it.
    pub steering: bool,
}

/// A user turn: text and what was attached to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl Prompt {
    pub(super) fn into_blocks(self) -> Vec<ContentBlock> {
        (!self.text.is_empty())
            .then(|| ContentBlock::from(self.text))
            .into_iter()
            .chain(self.attachments.into_iter().map(Attachment::into_block))
            .collect()
    }
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self {
            text,
            attachments: Vec::new(),
        }
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// Something attached to a prompt. Which variant to send is the caller's
/// choice, made against the agent's [`PromptCaps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attachment {
    /// Needs [`PromptCaps::image`].
    Image { mime_type: String, data: Vec<u8> },
    /// A text file's contents; needs [`PromptCaps::embedded_context`].
    Text { uri: String, text: String },
    /// A reference the agent resolves itself; every agent accepts it.
    Link { name: String, uri: String },
}

impl Attachment {
    /// The image as a `data:` URL, to show it; `None` for anything else.
    pub fn data_url(&self) -> Option<String> {
        match self {
            Self::Image { mime_type, data } => Some(data_url(mime_type, &BASE64.encode(data))),
            Self::Text { .. } | Self::Link { .. } => None,
        }
    }

    fn into_block(self) -> ContentBlock {
        match self {
            Self::Image { mime_type, data } => {
                ContentBlock::Image(ImageContent::new(BASE64.encode(data), mime_type))
            }
            Self::Text { uri, text } => ContentBlock::Resource(EmbeddedResource::new(
                EmbeddedResourceResource::TextResourceContents(TextResourceContents::new(
                    text, uri,
                )),
            )),
            Self::Link { name, uri } => ContentBlock::ResourceLink(ResourceLink::new(name, uri)),
        }
    }
}

/// A session setting the agent lets the user change (ACP `configOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// `mode`, `model`, `model_config`, `thought_level`, or the agent's own;
    /// a hint for presentation only.
    pub category: Option<String>,
    pub value: ConfigValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigValue {
    Select {
        current: String,
        choices: Vec<ConfigChoice>,
    },
    Toggle(bool),
}

/// One value of a [`ConfigValue::Select`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    /// Name of the group the agent listed it under, if any.
    pub group: Option<String>,
}

/// A new value for a [`ConfigOption`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigInput {
    /// One of a select's [`ConfigChoice::value`]s.
    Select(String),
    Toggle(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub content: String,
    pub done: bool,
    pub active: bool,
}

/// A command from the agent's `available_commands_update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// Without the leading `/`.
    pub name: String,
    pub description: String,
    /// What to write after the name, when the command takes input.
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionChoice {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once`, or `reject_always`.
    pub kind: String,
}
