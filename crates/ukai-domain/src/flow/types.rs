//! A run as a relay lists and reads it, and what a user orders of one.

use serde::{Deserialize, Serialize};
use ukai_proto::gateway::v1 as gw;

/// Where a relay lists the runs of its checkout (JSON, for the gateway);
/// `/<run id>` under it reads one, and a POST there sends an [`Order`].
pub const FLOWS_PATH: &str = "/flows";

/// How many runs a listing carries at most, the ones written last.
pub const RUNS_LISTED: usize = 100;

/// How much of a run's events one read carries at most; the rest follows
/// from [`RunChunk::next`].
pub const MAX_CHUNK: usize = 512 * 1024;

/// What a relay answers at [`FLOWS_PATH`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowListing {
    /// The runs kept for the checkout, the one written last first.
    pub runs: Vec<RunSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    /// The run's id: the name of its folder.
    pub id: String,
    pub state: RunState,
    /// When it last wrote something, in milliseconds since the epoch by the
    /// clock of the machine it runs on.
    pub at: u64,
}

/// How far a run is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// No result yet.
    #[default]
    Running,
    Done,
    /// A node found nothing to do: an early end, as a success.
    Stopped,
    /// It failed, or its process ended without a result.
    Failed,
}

impl RunState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }
}

/// A run's graph, and its events from an offset on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunChunk {
    /// The flow as ayaito's `toGraph` describes it, as JSON.
    pub graph: String,
    /// Whole lines of the run's `events.jsonl` from the offset asked for.
    pub events: String,
    /// Where to read on from.
    pub next: u64,
    pub state: RunState,
    /// What the run answered when it ended, as JSON, cut when long.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

/// The query of a read.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ReadQuery {
    #[serde(default)]
    pub after: u64,
}

/// Something to tell a run: with a `message`, the agent of `node` reads it
/// and goes on with its task; without one, that agent is stopped and answers
/// from what it has done, or without a `node` either, the run is stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    /// The agent to reach: its node's name, `name#item` in a forEach, or
    /// its session's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Order {
    /// What is wrong with it, if anything.
    pub fn problem(&self) -> Option<&'static str> {
        let one_line = |text: &str| !text.trim().is_empty() && !text.chars().any(char::is_control);
        match (&self.node, &self.message) {
            (Some(node), _) if !one_line(node) => Some("the node to reach is not a name"),
            (None, Some(_)) => Some("a message needs the node whose agent it is for"),
            (_, Some(message)) if message.trim().is_empty() => Some("the message is empty"),
            _ => None,
        }
    }
}

/// What ayaito said of an order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ordered {
    pub said: String,
}

/// A flow for `ukai_workspace::flows::start` to run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartRequest {
    /// What the run id starts with.
    pub name: Option<String>,
    /// The TypeScript module whose default export is the flow. Absent to
    /// run the flow saved with `run` again.
    pub script: Option<String>,
    /// The flow's input, as JSON. Absent, the script's export named `input`.
    pub input: Option<serde_json::Value>,
    /// The id of an earlier run to resume from its checkpoints.
    pub run: Option<String>,
}

/// `text` if a run can have it as its id: the name of a folder, and an
/// argument that is no option.
pub fn run_id(text: &str) -> Option<&str> {
    let named = !text.is_empty()
        && text.len() <= 128
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        && !text.starts_with(['.', '-']);
    named.then_some(text)
}

impl From<RunState> for gw::FlowState {
    fn from(state: RunState) -> Self {
        match state {
            RunState::Running => Self::Running,
            RunState::Done => Self::Done,
            RunState::Stopped => Self::Stopped,
            RunState::Failed => Self::Failed,
        }
    }
}

impl From<gw::FlowState> for RunState {
    fn from(state: gw::FlowState) -> Self {
        match state {
            gw::FlowState::Running => Self::Running,
            gw::FlowState::Done => Self::Done,
            gw::FlowState::Stopped => Self::Stopped,
            gw::FlowState::Failed => Self::Failed,
        }
    }
}

impl From<FlowListing> for gw::FlowListing {
    fn from(listing: FlowListing) -> Self {
        Self {
            runs: listing
                .runs
                .into_iter()
                .map(|run| gw::FlowSummary {
                    id: run.id,
                    state: gw::FlowState::from(run.state).into(),
                    at: run.at,
                })
                .collect(),
        }
    }
}

impl From<gw::FlowListing> for FlowListing {
    fn from(listing: gw::FlowListing) -> Self {
        Self {
            runs: listing
                .runs
                .into_iter()
                .map(|run| RunSummary {
                    state: run.state().into(),
                    id: run.id,
                    at: run.at,
                })
                .collect(),
        }
    }
}

impl From<RunChunk> for gw::FlowRun {
    fn from(chunk: RunChunk) -> Self {
        Self {
            graph: chunk.graph,
            events: chunk.events,
            next: chunk.next,
            state: gw::FlowState::from(chunk.state).into(),
            result: chunk.result,
        }
    }
}

impl From<gw::FlowRun> for RunChunk {
    fn from(run: gw::FlowRun) -> Self {
        Self {
            state: run.state().into(),
            graph: run.graph,
            events: run.events,
            next: run.next,
            result: run.result,
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("weekly-1a2b", true)]
    #[case("a.b_c", true)]
    #[case("", false)]
    #[case(".hidden", false)]
    #[case("-x", false)]
    #[case("a/b", false)]
    #[case("a b", false)]
    #[case("..", false)]
    fn a_run_id_names_a_folder(#[case] text: &str, #[case] valid: bool) {
        assert_eq!(run_id(text).is_some(), valid);
    }

    #[rstest]
    #[case::steer(Some("fix"), Some("go on"), None)]
    #[case::stop_agent(Some("fix#2"), None, None)]
    #[case::stop_run(None, None, None)]
    #[case::message_for_nobody(None, Some("hi"), Some("a message needs the node"))]
    #[case::empty_message(Some("fix"), Some("  "), Some("the message is empty"))]
    #[case::empty_node(Some(" "), None, Some("not a name"))]
    #[case::node_of_lines(Some("a\nb"), None, Some("not a name"))]
    fn an_order_is_checked(
        #[case] node: Option<&str>,
        #[case] message: Option<&str>,
        #[case] problem: Option<&str>,
    ) {
        let order = Order {
            node: node.map(str::to_owned),
            message: message.map(str::to_owned),
        };
        match (order.problem(), problem) {
            (None, None) => {}
            (Some(found), Some(expected)) => assert!(found.contains(expected), "{found}"),
            (found, expected) => panic!("{found:?} is not {expected:?}"),
        }
    }

    #[rstest]
    #[case(RunState::Running)]
    #[case(RunState::Done)]
    #[case(RunState::Stopped)]
    #[case(RunState::Failed)]
    fn the_wire_keeps_a_run(#[case] state: RunState) {
        let chunk = RunChunk {
            graph: r#"{"nodes":[]}"#.to_owned(),
            events: "{}\n".to_owned(),
            next: 3,
            state,
            result: Some("{}".to_owned()),
        };
        assert_eq!(RunChunk::from(gw::FlowRun::from(chunk.clone())), chunk);
        let listing = FlowListing {
            runs: vec![RunSummary {
                id: "a".to_owned(),
                state,
                at: 7,
            }],
        };
        assert_eq!(
            FlowListing::from(gw::FlowListing::from(listing.clone())),
            listing
        );
    }
}
