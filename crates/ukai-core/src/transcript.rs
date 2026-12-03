//! The visible history of one agent session, folded from [`SessionEvent`]s.

use std::path::PathBuf;
use std::sync::Arc;

use ukai_acp::{
    Attachment, AuthChoice, Background, BackgroundKind, ConfigOption, FileDiff, PastSession,
    PermissionChoice, PermissionId, PlanItem, Prompt, PromptCaps, RestoreOutcome, SessionEvent,
    SlashCommand, ToolStatus, Update, Usage,
};
use ukai_domain::checkout::CommandOutput;

use crate::permission::{Answer, Origin, Saved};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connecting,
    /// Ready for a prompt.
    Idle,
    /// A prompt turn is running.
    Busy,
    Closed {
        error: Option<String>,
    },
}

/// How the session reaches its agent, apart from [`Status`]: a dropped
/// connection to an agent that keeps sessions is reconnected quietly, and only
/// becomes [`Status::Closed`] once that fails.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Connected,
    /// The connection dropped while idle; the next prompt reaches the
    /// session again first. Nothing for the user to act on.
    Detached,
    /// Reaching the session again, for a running turn or a prompt.
    Reconnecting { attempt: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    User {
        text: String,
        /// What was attached to the turn.
        attachments: Vec<Sent>,
    },
    Agent {
        text: String,
    },
    Thought {
        text: String,
    },
    Tool {
        id: String,
        title: String,
        kind: String,
        status: ToolStatus,
        diffs: Vec<FileDiff>,
        /// What the subagent the call started said and did, folded like the
        /// transcript's own entries; empty for other calls.
        children: Vec<Entry>,
    },
    Plan {
        items: Vec<PlanItem>,
    },
    Permission {
        id: PermissionId,
        title: String,
        /// The ACP `ToolKind` of the call it asks about, when known.
        kind: Option<String>,
        options: Vec<PermissionChoice>,
        /// Name of the chosen option, or `cancelled`; `None` while pending.
        answer: Option<String>,
        /// What the user had saved to always allow, when that answered it.
        rule: Option<Saved>,
    },
    FileWritten {
        path: PathBuf,
    },
    Notice {
        text: String,
        error: bool,
    },
    /// A command the user ran in the checkout with `!` (`crate::shell`).
    Shell {
        /// Tells the run apart, for its output to land in its entry.
        id: u64,
        command: String,
        /// `None` while it runs; why it could not run, or what it printed.
        result: Option<Result<CommandOutput, String>>,
        /// What it printed went to the agent with a prompt.
        sent: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub agent: Option<String>,
    pub status: Status,
    pub entries: Vec<Entry>,
    /// What the agent accepts in a prompt, known once it is ready.
    pub prompt_caps: PromptCaps,
    /// The agent's latest report of context use and cost, if it sends any.
    pub usage: Option<Usage>,
    /// Settings the agent lets the user change, e.g. model or reasoning effort.
    pub config: Vec<ConfigOption>,
    /// The slash commands the agent last said it offers.
    pub commands: Vec<SlashCommand>,
    /// What the user sent while a turn ran, for an agent that cannot be
    /// steered: the turn is being stopped, and this goes out once it has.
    pub queued: Option<Queued>,
    /// The ACP session this transcript is of, known once it is ready.
    pub session_id: Option<String>,
    /// What the agent calls the session, if it names it (see [`Self::title`]).
    pub session_title: Option<String>,
    /// The agent's other sessions the pane could switch to.
    pub history: History,
    /// A newer release of the agent, offered before the session is created:
    /// restart to update, or [`Self::skip_update`] and start as it is.
    pub update: Option<Update>,
    /// The agent wants the user signed in before it opens the session: pick
    /// one of these, then [`Self::chose_sign_in`].
    pub sign_in: Option<SignIn>,
    pub connection: Connection,
    /// What the session goes on with outside a prompt turn, oldest first: a
    /// turn that ended with some left has not said everything yet.
    pub background: Vec<Background>,
    /// While reconnecting, the history the agent replays, which replaces
    /// [`Self::entries`] once the session is back (see [`reconcile`]).
    replay: Option<Vec<Entry>>,
    /// Prompts recorded while not connected: they go out once the session is
    /// back, after its replay, so the replay does not have them.
    unsent: usize,
}

/// The agent's earlier sessions, as far as the pane has asked for them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum History {
    /// The agent cannot list its sessions (or is not ready yet).
    #[default]
    Unsupported,
    /// It can; nobody has asked yet.
    Available,
    Loading,
    /// Newest first, without the pane's own session.
    Loaded(Vec<PastSession>),
    Failed(String),
}

/// Something attached to a user's message, as the message shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub name: String,
    /// An image, as a `data:` URL: it is shown rather than named. Shared,
    /// since entries are cloned to render them.
    pub image: Option<Arc<str>>,
}

impl Sent {
    /// `attachment`, sent under `name`.
    pub fn new(name: impl Into<String>, attachment: &Attachment) -> Self {
        Self {
            name: name.into(),
            image: attachment.data_url().map(Arc::from),
        }
    }

    /// An image the agent replays, which comes without a name.
    fn replayed(url: String) -> Self {
        Self {
            name: "image".to_owned(),
            image: Some(Arc::from(url)),
        }
    }
}

/// A message sent while a turn runs to an agent without
/// [`PromptCaps::steering`]: the turn is stopped, and this is sent as the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Queued {
    pub text: String,
    /// Each attachment with the name it is shown under.
    pub attachments: Vec<(String, Attachment)>,
}

impl Queued {
    /// The attachments as the message shows them.
    pub fn shown(&self) -> Vec<Sent> {
        self.attachments
            .iter()
            .map(|(name, attachment)| Sent::new(name.clone(), attachment))
            .collect()
    }

    pub fn prompt(&self) -> Prompt {
        Prompt {
            text: self.text.clone(),
            attachments: self.attachments.iter().map(|(_, a)| a.clone()).collect(),
        }
    }
}

impl Default for Transcript {
    fn default() -> Self {
        Self {
            agent: None,
            status: Status::Connecting,
            entries: Vec::new(),
            prompt_caps: PromptCaps::default(),
            session_id: None,
            session_title: None,
            history: History::Unsupported,
            usage: None,
            config: Vec::new(),
            commands: Vec::new(),
            queued: None,
            update: None,
            sign_in: None,
            connection: Connection::Connected,
            background: Vec::new(),
            replay: None,
            unsent: 0,
        }
    }
}

/// The ways an agent offered to sign in, from [`SessionEvent::AuthRequired`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub methods: Vec<AuthChoice>,
    /// Why the last attempt did not do.
    pub error: Option<String>,
}

/// Something in a session the user should hear about even when not looking
/// at its pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alert {
    /// A turn ended on its own (not by the user's cancel), with
    /// `background` tasks left running that the agent may yet answer.
    Finished { background: usize },
    /// The agent is blocked on a permission request.
    NeedsInput { title: String },
    /// A new session waits on whether to update the agent first.
    UpdateAvailable { package: String, latest: String },
    /// A session waits on the user to sign in to its agent.
    SignInRequired,
    /// A prompt failed or the connection dropped.
    Failed { message: String },
}

impl Alert {
    /// The alert `event` raises in a session that stands as `transcript`
    /// before it, if any.
    pub fn of(event: &SessionEvent, transcript: &Transcript) -> Option<Self> {
        let background = transcript.background_tasks().count();
        match event {
            SessionEvent::TurnEnded { stop_reason, .. } if stop_reason != "cancelled" => {
                Some(Self::Finished { background })
            }
            // A turn the agent ran with no prompt ends like any other,
            // unless the user has started one meanwhile.
            SessionEvent::BackgroundEnded { id }
                if transcript.status == Status::Idle
                    && transcript.background.iter().any(|running| {
                        running.id == *id && running.kind == BackgroundKind::Turn
                    }) =>
            {
                Some(Self::Finished { background })
            }
            SessionEvent::PermissionRequested { title, .. } => Some(Self::NeedsInput {
                title: title.clone(),
            }),
            SessionEvent::PromptFailed { message } => Some(Self::Failed {
                message: message.clone(),
            }),
            SessionEvent::UpdateAvailable(update) => Some(Self::UpdateAvailable {
                package: update.package.clone(),
                latest: update.latest.clone(),
            }),
            SessionEvent::AuthRequired { .. } => Some(Self::SignInRequired),
            SessionEvent::Closed { error: Some(error) } => Some(Self::Failed {
                message: format!("disconnected: {error}"),
            }),
            _ => None,
        }
    }

    /// One line for a notification body.
    pub fn summary(&self) -> String {
        match self {
            Self::Finished { background: 0 } => "Finished its turn".to_owned(),
            Self::Finished { background: 1 } => {
                "Ended its turn; 1 background task is still running".to_owned()
            }
            Self::Finished { background } => {
                format!("Ended its turn; {background} background tasks are still running")
            }
            Self::NeedsInput { title } => format!("Needs permission: {title}"),
            Self::UpdateAvailable { package, latest } => {
                format!("{package} {latest} is out; update before starting?")
            }
            Self::SignInRequired => "Needs you to sign in".to_owned(),
            Self::Failed { message } => message.clone(),
        }
    }
}

impl Transcript {
    /// What the session is about, for where its pane is listed: the title
    /// the agent gave it, else the first line of the first prompt.
    pub fn title(&self) -> Option<&str> {
        let named = self.session_title.as_deref().map(str::trim);
        named.filter(|title| !title.is_empty()).or_else(|| {
            // While reconnecting, the replay is the session's history.
            let entries = match &self.replay {
                Some(replay) if !replay.is_empty() => replay,
                _ => &self.entries,
            };
            entries.iter().find_map(|entry| match entry {
                Entry::User { text, .. } => {
                    // A secretary's or a heartbeat's prompt is titled by what it asks.
                    let text = ukai_domain::heartbeat::asked(text);
                    text.lines().map(str::trim).find(|line| !line.is_empty())
                }
                _ => None,
            })
        })
    }

    /// Note that the session list was asked for; `false` if the agent cannot list.
    pub fn history_requested(&mut self) -> bool {
        if self.history == History::Unsupported {
            return false;
        }
        self.history = History::Loading;
        true
    }

    /// Record a prompt the user sent, with what was attached to it. It
    /// carried the commands [`Self::unsent_shell`] lists.
    pub fn push_prompt(&mut self, text: impl Into<String>, attachments: Vec<Sent>) {
        for entry in &mut self.entries {
            if let Entry::Shell {
                result: Some(Ok(_)),
                sent,
                ..
            } = entry
            {
                *sent = true;
            }
        }
        self.entries.push(Entry::User {
            text: text.into(),
            attachments,
        });
        if self.connection != Connection::Connected {
            self.unsent += 1;
        }
        self.status = Status::Busy;
    }

    /// Record a command the user started with `!`; its id finishes it.
    pub fn start_shell(&mut self, command: impl Into<String>) -> u64 {
        let id = self
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Shell { .. }))
            .count() as u64;
        self.entries.push(Entry::Shell {
            id,
            command: command.into(),
            result: None,
            sent: false,
        });
        id
    }

    /// Record how the command `id` went.
    pub fn finish_shell(&mut self, id: u64, outcome: Result<CommandOutput, String>) {
        if let Some(Entry::Shell { result, .. }) = self
            .entries
            .iter_mut()
            .rev()
            .find(|entry| matches!(entry, Entry::Shell { id: run, .. } if *run == id))
        {
            *result = Some(outcome);
        }
    }

    /// The commands that finished and no prompt told the agent about yet,
    /// for the next one to; those that could not run are left out, and
    /// [`Self::push_prompt`] counts these as told.
    pub fn unsent_shell(&self) -> Vec<(&str, &CommandOutput)> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Shell {
                    command,
                    result: Some(Ok(output)),
                    sent: false,
                    ..
                } => Some((command.as_str(), output)),
                _ => None,
            })
            .collect()
    }

    /// Record the user's answer to a permission request.
    pub fn answer_permission(&mut self, id: PermissionId, answer: impl Into<String>) {
        self.set_answer(id, answer.into(), None);
    }

    /// Record that a rule answered a permission request (`permission::decide`).
    pub fn answer_permission_by(&mut self, id: PermissionId, answer: &Answer) {
        let rule = match &answer.origin {
            Origin::Config => None,
            Origin::Saved(saved) => Some(saved.clone()),
        };
        self.set_answer(id, answer.label(), rule);
    }

    fn set_answer(&mut self, id: PermissionId, answer: String, by: Option<Saved>) {
        // A request asked again while reconnecting is in the replay.
        let entries = self.replay.iter_mut().chain([&mut self.entries]);
        for entry in entries.flat_map(|entries| entries.iter_mut().rev()) {
            if let Entry::Permission {
                id: asked,
                answer: slot,
                rule,
                ..
            } = entry
                && *asked == id
            {
                *slot = Some(answer);
                *rule = by;
                return;
            }
        }
    }

    /// The ACP `ToolKind` of tool call `id`, a subagent's included: what a
    /// permission request that does not say its kind asks about.
    pub fn tool_kind(&self, id: &str) -> Option<&str> {
        fn find<'a>(entries: &'a [Entry], id: &str) -> Option<&'a str> {
            entries.iter().rev().find_map(|entry| match entry {
                Entry::Tool { id: call, kind, .. } if call == id => Some(kind.as_str()),
                Entry::Tool { children, .. } => find(children, id),
                _ => None,
            })
        }
        self.replay
            .iter()
            .chain([&self.entries])
            .find_map(|entries| find(entries, id))
    }

    /// What the agent left running and hears the end of, as against a turn
    /// of its own ([`Self::working_unprompted`]).
    pub fn background_tasks(&self) -> impl Iterator<Item = &Background> {
        self.background
            .iter()
            .filter(|running| running.kind == BackgroundKind::Task)
    }

    /// Whether the agent runs a turn nobody prompted, such as to answer the
    /// end of a background task: it works, though [`Self::status`] is idle.
    pub fn working_unprompted(&self) -> bool {
        self.background
            .iter()
            .any(|running| running.kind == BackgroundKind::Turn)
    }

    /// Whether the agent is blocked on a permission request nobody answered.
    pub fn awaiting_permission(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry, Entry::Permission { answer: None, .. }))
    }

    /// Record a cancel: every pending permission request is answered with it.
    pub fn cancel(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Permission {
                answer: answer @ None,
                ..
            } = entry
            {
                *answer = Some("cancelled".to_owned());
            }
        }
    }

    /// Queue `message` to follow the running turn, which the caller stops. A
    /// second message before the turn has stopped joins the first.
    pub fn queue(&mut self, message: Queued) {
        self.cancel();
        match &mut self.queued {
            Some(queued) => {
                if queued.text.is_empty() {
                    queued.text = message.text;
                } else if !message.text.is_empty() {
                    queued.text = format!("{}\n\n{}", queued.text, message.text);
                }
                queued.attachments.extend(message.attachments);
            }
            None => self.queued = Some(message),
        }
    }

    /// The queued [`Queued`], once the turn it waits on is over: send it when
    /// the status is [`Status::Idle`], hand it back to the user otherwise.
    pub fn take_queued(&mut self) -> Option<Queued> {
        match self.status {
            Status::Busy | Status::Connecting => None,
            Status::Idle | Status::Closed { .. } => self.queued.take(),
        }
    }

    /// Start the session on the agent as it is, past [`Self::update`].
    pub fn skip_update(&mut self) {
        self.update = None;
    }

    /// A sign-in method was chosen: the session tries it, and asks again
    /// if it does not do.
    pub fn chose_sign_in(&mut self) {
        self.sign_in = None;
    }

    pub fn apply(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::AuthRequired { methods, error } => {
                self.sign_in = Some(SignIn { methods, error });
            }
            SessionEvent::UpdateAvailable(update) => self.update = Some(update),
            SessionEvent::UpdateMissed(Update {
                package,
                current,
                latest,
            }) => self.entries.push(Entry::Notice {
                text: format!(
                    "restarted, but {package} is still {current} (latest {latest}): the agent's \
                     command or image fixes its version; run it as `npx -y {package}@latest` \
                     to follow releases"
                ),
                error: true,
            }),
            // Reaching a session again is quiet, however long it takes.
            SessionEvent::Preparing { .. } if self.connection != Connection::Connected => {}
            SessionEvent::Preparing { message } => self.entries.push(Entry::Notice {
                text: message,
                error: false,
            }),
            SessionEvent::Detached => self.connection = Connection::Detached,
            SessionEvent::Reconnecting { attempt } => {
                self.connection = Connection::Reconnecting { attempt };
                // A failed attempt may have replayed part of the history.
                self.replay = Some(Vec::new());
                // The replay, and the relay after it, say what still runs.
                self.background.clear();
            }
            SessionEvent::BackgroundStarted(started) => {
                match self
                    .background
                    .iter_mut()
                    .find(|running| running.id == started.id)
                {
                    Some(running) => *running = started,
                    None => self.background.push(started),
                }
            }
            SessionEvent::BackgroundEnded { id } => {
                self.background.retain(|running| running.id != id);
            }
            SessionEvent::TurnRunning => self.status = Status::Busy,
            SessionEvent::Ready {
                agent,
                restore,
                prompt,
                config,
                session_id,
                list_sessions,
                ..
            } => {
                self.sign_in = None;
                self.agent = agent;
                self.session_id = Some(session_id);
                self.history = if list_sessions {
                    History::Available
                } else {
                    History::Unsupported
                };
                self.prompt_caps = prompt;
                self.config = config;
                if let Some(replay) = self.replay.take() {
                    self.entries = match restore {
                        RestoreOutcome::Replayed => {
                            reconcile(std::mem::take(&mut self.entries), replay, self.unsent)
                        }
                        // Nothing was replayed: what is shown stays, but
                        // requests of the old connection cannot be answered.
                        _ => std::mem::take(&mut self.entries)
                            .into_iter()
                            .filter(|entry| {
                                !matches!(entry, Entry::Permission { answer: None, .. })
                            })
                            .collect(),
                    };
                }
                self.connection = Connection::Connected;
                // Prompts sent while away go out now, so their turn is on.
                self.status = if self.unsent > 0 {
                    Status::Busy
                } else {
                    Status::Idle
                };
                self.unsent = 0;
                let notice = match restore {
                    RestoreOutcome::Fresh | RestoreOutcome::Replayed => None,
                    RestoreOutcome::Resumed => {
                        Some("session resumed; earlier messages were not replayed")
                    }
                    RestoreOutcome::Unsupported => {
                        Some("this agent cannot restore sessions; started a new one")
                    }
                    RestoreOutcome::Missing => {
                        Some("the agent no longer has this session; started a new one")
                    }
                };
                if let Some(text) = notice {
                    self.entries.push(Entry::Notice {
                        text: text.to_owned(),
                        error: false,
                    });
                }
            }
            SessionEvent::ConfigChanged { options } => self.config = options,
            SessionEvent::Sessions { mut sessions } => {
                sessions.retain(|past| self.session_id.as_ref() != Some(&past.id));
                // ISO 8601 in one format sorts as text; undated sessions go last.
                sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                self.history = History::Loaded(sessions);
            }
            SessionEvent::SessionsFailed { message } => self.history = History::Failed(message),
            SessionEvent::ConfigFailed { message } => self.entries.push(Entry::Notice {
                text: format!("could not change the setting: {message}"),
                error: true,
            }),
            SessionEvent::UserMessage { text } => match self.history_mut().last_mut() {
                Some(Entry::User { text: last, .. }) => last.push_str(&text),
                _ => self.history_mut().push(Entry::User {
                    text,
                    attachments: Vec::new(),
                }),
            },
            SessionEvent::UserImage { url } => match self.history_mut().last_mut() {
                Some(Entry::User { attachments, .. }) => attachments.push(Sent::replayed(url)),
                _ => self.history_mut().push(Entry::User {
                    text: String::new(),
                    attachments: vec![Sent::replayed(url)],
                }),
            },
            event @ (SessionEvent::AgentMessage { .. }
            | SessionEvent::AgentThought { .. }
            | SessionEvent::ToolCall { .. }
            | SessionEvent::ToolCallUpdate { .. }) => fold(self.history_mut(), event),
            SessionEvent::Subagent { parent, event } => {
                match tool_mut(self.history_mut(), &parent) {
                    Some(Entry::Tool { children, .. }) => fold(children, *event),
                    // A subagent of a call we never saw: show it as the agent's own.
                    _ => self.apply(*event),
                }
            }
            SessionEvent::Plan { entries: items } => {
                // One plan per turn: later plans replace the earlier one in place.
                let entries = self.history_mut();
                let turn_start = entries
                    .iter()
                    .rposition(|entry| matches!(entry, Entry::User { .. }))
                    .map_or(0, |index| index + 1);
                match entries.get_mut(turn_start..).and_then(|turn| {
                    turn.iter_mut()
                        .find(|entry| matches!(entry, Entry::Plan { .. }))
                }) {
                    Some(Entry::Plan { items: current }) => *current = items,
                    _ => entries.push(Entry::Plan { items }),
                }
            }
            SessionEvent::Commands { commands } => self.commands = commands,
            SessionEvent::Title { title } => self.session_title = title,
            // A request asked again on reconnecting follows the replay.
            SessionEvent::PermissionRequested {
                id,
                tool_call,
                title,
                kind,
                options,
            } => {
                let kind = kind.or_else(|| self.tool_kind(&tool_call).map(str::to_owned));
                self.history_mut().push(Entry::Permission {
                    id,
                    title,
                    kind,
                    options,
                    answer: None,
                    rule: None,
                });
            }
            SessionEvent::FileWritten { path } => {
                self.history_mut().push(Entry::FileWritten { path });
            }
            SessionEvent::Usage(usage) => self.usage = Some(usage),
            // The pane went running when it sent the prompt.
            SessionEvent::TurnStarted => {}
            SessionEvent::TurnEnded { stop_reason, .. } => {
                if stop_reason != "end_turn" {
                    self.entries.push(Entry::Notice {
                        text: format!("turn ended: {stop_reason}"),
                        error: false,
                    });
                }
                self.status = Status::Idle;
            }
            SessionEvent::SteerFailed { message } => self.entries.push(Entry::Notice {
                text: format!("could not steer the turn: {message}"),
                error: true,
            }),
            SessionEvent::PromptFailed { message } => {
                self.entries.push(Entry::Notice {
                    text: message,
                    error: true,
                });
                self.status = Status::Idle;
            }
            SessionEvent::Closed { error } => {
                if let Some(error) = &error {
                    self.entries.push(Entry::Notice {
                        text: format!("disconnected: {error}"),
                        error: true,
                    });
                }
                self.update = None;
                self.sign_in = None;
                self.replay = None;
                self.background.clear();
                self.unsent = 0;
                self.connection = Connection::Connected;
                self.status = Status::Closed { error };
            }
        }
    }

    /// Where the agent's history goes: the replay while reconnecting, else
    /// what is shown.
    fn history_mut(&mut self) -> &mut Vec<Entry> {
        self.replay.as_mut().unwrap_or(&mut self.entries)
    }
}

mod fold;
mod label;

use fold::{fold, reconcile, tool_mut};
pub(crate) use label::tokens;
pub use label::{session_label, updated_label, usage_label};

#[cfg(test)]
mod tests;
