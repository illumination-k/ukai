//! What a pane shows.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use ukai_acp::PaneWorkspace;

use crate::project::ProjectId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PaneContent {
    /// Freshly opened; the user picks what goes in it.
    Empty,
    /// A session with `[agents.<agent>]` of `project`.
    Agent {
        project: ProjectId,
        agent: String,
        /// ACP session id once the agent is ready, used to continue the
        /// session after a restart.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        /// For a gateway agent: the workspace the pane's connections ask for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<PaneWorkspace>,
    },
    Report {
        project: ProjectId,
        /// Relative to the project root, or to the checkout of the workspace
        /// in [`ReportSource::Agent`].
        path: PathBuf,
        /// Where the file is read from; the project's own tree unless said
        /// otherwise, which is also what files written before panes had a
        /// source mean.
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        source: ReportSource,
    },
    /// A web page served on `port`: a server on this machine, or one a
    /// gateway agent runs in its workspace, reached through a tunnel.
    Browser {
        project: ProjectId,
        port: u16,
        /// Where on the server the pane starts: `/`-prefixed, with any query.
        path: String,
        /// Where the port is: this machine unless said otherwise, as for a
        /// report.
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        source: ReportSource,
    },
    /// A schedule the gateway behind `[agents.<agent>]` of `project` runs;
    /// `None` while a new one is being written and not yet saved.
    Schedule {
        project: ProjectId,
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<String>,
    },
    /// A note of the knowledge the gateway behind `[agents.<agent>]` of
    /// `project` keeps for its repository; `None` while a new one is being
    /// written and not yet saved.
    Note {
        project: ProjectId,
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// The changes of a workspace's checkout: this machine's, or a gateway
    /// agent's, named as a report's source names it.
    Diff {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        place: ReportSource,
    },
    /// What each turn of a gateway agent's workspace took, as its gateway's
    /// store keeps it; named as a diff's place is.
    Metrics {
        project: ProjectId,
        place: ReportSource,
    },
    /// What each turn took across every workspace of every gateway the open
    /// projects declare.
    MetricsOverview,
    /// A run of an ayaito flow in a workspace's checkout, on its graph
    /// (`crate::flow`); the workspace is named as a diff's is, the run by
    /// its id.
    Flow {
        project: ProjectId,
        run: String,
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        place: ReportSource,
    },
    /// A shell in a workspace's checkout, named as a diff's is. The shell
    /// itself is not kept: after a restart the pane starts a new one there.
    Terminal {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        place: ReportSource,
    },
}

/// Where a report pane reads its file from, and where a browser pane's port
/// is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReportSource {
    /// The project root on this machine.
    #[default]
    Project,
    /// The workspace of a gateway agent, served from its pod through the
    /// gateway. The agent and workspace are named rather than the pane that
    /// opened them, so the report survives a restart — and closing the agent
    /// pane — as long as the workspace is still running.
    Agent {
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<PaneWorkspace>,
    },
}

impl ReportSource {
    pub fn is_project(&self) -> bool {
        matches!(self, Self::Project)
    }

    /// The gateway agent whose workspace this reads, if any.
    pub fn agent(&self) -> Option<&str> {
        match self {
            Self::Project => None,
            Self::Agent { agent, .. } => Some(agent),
        }
    }

    pub fn workspace(&self) -> Option<&PaneWorkspace> {
        match self {
            Self::Project => None,
            Self::Agent { workspace, .. } => workspace.as_ref(),
        }
    }
}

impl PaneContent {
    /// Whether a pane showing `self` already shows `other`, so opening
    /// `other` can go there instead of to a new pane: the same thing, where
    /// a browser is the same server whatever page it is on.
    pub fn shows_same(&self, other: &PaneContent) -> bool {
        match (self, other) {
            (
                PaneContent::Browser {
                    project,
                    port,
                    source,
                    ..
                },
                PaneContent::Browser {
                    project: other_project,
                    port: other_port,
                    source: other_source,
                    ..
                },
            ) => project == other_project && port == other_port && source == other_source,
            _ => self == other,
        }
    }

    pub fn project(&self) -> Option<&ProjectId> {
        match self {
            PaneContent::Empty | PaneContent::MetricsOverview => None,
            PaneContent::Agent { project, .. }
            | PaneContent::Report { project, .. }
            | PaneContent::Browser { project, .. }
            | PaneContent::Schedule { project, .. }
            | PaneContent::Note { project, .. }
            | PaneContent::Diff { project, .. }
            | PaneContent::Metrics { project, .. }
            | PaneContent::Flow { project, .. }
            | PaneContent::Terminal { project, .. } => Some(project),
        }
    }
}
