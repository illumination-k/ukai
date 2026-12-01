//! What each turn of a session took, as a gateway keeps it (see "ターンの
//! メトリクス" in `docs/design.md`). A gateway agent's relay measures its
//! sessions' turns and sends each to the gateway ([`MetricsEndpoint`]),
//! which has `ukai-store` keep it. The app reads a workspace's turns back
//! through the gateway ([`MetricsReader`]).
//!
//! A run of an ayaito flow is no part of a turn: its agents are not the
//! session's. The relay sends what each run took, read from its folder
//! (`ukai_workspace::flows::Store::measure`), the same way
//! ([`MetricsEndpoint::record_flow`]), and the summary a reader gets holds
//! the runs beside the turns.

use std::time::Duration;

use ukai_acp::{PaneWorkspace, ResolveError};
use ukai_config::{AgentSpec, Source};
use ukai_domain::metrics::{FlowRunRecord, TurnRecord, TurnsSummary};
use ukai_proto::gateway::v1 as gw;
use ukai_proto::gateway::v1::metrics_client::MetricsClient;
use ukai_proto::gateway::v1::workspace_metrics_client::WorkspaceMetricsClient;

use crate::gateway::{AgentEndpoint, ResolvedAgent};

/// Recording the turns of an agent pod's own workspace, as its relay does:
/// the gateway knows the workspace and agent by the relay's token.
#[derive(Debug, Clone)]
pub struct MetricsEndpoint {
    gateway: AgentEndpoint,
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("{}", .0.join("; "))]
    Refused(Vec<String>),
    #[error("the gateway keeps no metrics")]
    Unavailable,
    #[error("the gateway's metrics failed: {0}")]
    Failed(String),
}

impl From<tonic::Status> for RecordError {
    fn from(status: tonic::Status) -> Self {
        match status.code() {
            tonic::Code::Unavailable => Self::Unavailable,
            _ => Self::Failed(status.message().to_owned()),
        }
    }
}

impl MetricsEndpoint {
    /// The gateway at `gateway` (e.g. `http://ukai-gateway`), with the
    /// relay's `token`.
    pub fn for_workspace(gateway: &str, token: &str) -> Result<Self, ResolveError> {
        Ok(Self {
            gateway: AgentEndpoint::for_workspace(gateway, token, TIMEOUT)?,
        })
    }

    fn client(&self) -> WorkspaceMetricsClient<crate::grpc::Channel> {
        WorkspaceMetricsClient::new(self.gateway.channel())
    }

    pub async fn record(&self, turn: TurnRecord) -> Result<(), RecordError> {
        let request = gw::WorkspaceRecordRequest {
            turn: Some(turn.into()),
        };
        kept(self.client().record(request).await?)
    }

    /// Record `run` of a flow in the workspace's checkout, in place of what
    /// was recorded of that run before.
    pub async fn record_flow(&self, run: FlowRunRecord) -> Result<(), RecordError> {
        let request = gw::WorkspaceRecordFlowRequest {
            run: Some(run.into()),
        };
        kept(self.client().record_flow(request).await?)
    }
}

/// Whether the gateway kept what it was sent.
fn kept(
    answer: tonic::Response<ukai_proto::metrics::v1::RecordResponse>,
) -> Result<(), RecordError> {
    let response = answer.into_inner();
    if response.problems.is_empty() {
        Ok(())
    } else {
        Err(RecordError::Refused(response.problems))
    }
}

const TIMEOUT: Duration = Duration::from_secs(10);

/// Reading the turns of a gateway agent's workspace, or of every workspace
/// of a gateway, as the app does.
#[derive(Debug, Clone)]
pub struct MetricsReader {
    /// No agent for every workspace, of every agent.
    gateway: AgentEndpoint,
    /// `None` for every workspace, of every agent.
    workspace: Option<gw::Workspace>,
}

impl MetricsReader {
    /// The turns of `workspace` for `spec`, or `None` when the agent is not
    /// a gateway agent: only a gateway's relays measure turns.
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        workspace: Option<&PaneWorkspace>,
    ) -> Result<Option<Self>, ResolveError> {
        let found = AgentEndpoint::resolve_in(spec, lookup, workspace, TIMEOUT)?;
        Ok(found.map(|(gateway, workspace)| Self {
            gateway,
            workspace: Some(workspace),
        }))
    }

    /// The turns of every workspace and agent of the gateway behind `spec`,
    /// or `None` when it is not a gateway agent.
    pub fn every_workspace(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
    ) -> Result<Option<Self>, ResolveError> {
        let Some(agent) = ResolvedAgent::resolve(spec, lookup)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            gateway: AgentEndpoint::gateway(
                agent.gateway.client(|builder| builder.timeout(TIMEOUT))?,
                agent.root,
            ),
            workspace: None,
        }))
    }

    /// The gateway's root URL: readers of one gateway read the same turns.
    pub fn gateway(&self) -> &str {
        self.gateway.root()
    }

    fn client(&self) -> MetricsClient<crate::grpc::Channel> {
        MetricsClient::new(self.gateway.channel())
    }

    /// The workspace's turns, or every workspace's (only `session`'s, if
    /// given), newest first, at most `limit` (0 for the store's limit).
    pub async fn list(
        &self,
        session: Option<&str>,
        limit: u32,
    ) -> Result<Vec<TurnRecord>, RecordError> {
        let request = gw::ListTurnsRequest {
            agent: self.gateway.agent().to_owned(),
            workspace: self.workspace.clone(),
            session: session.map(str::to_owned),
            limit,
            every_workspace: self.workspace.is_none(),
        };
        let listed = self.client().list(request).await?.into_inner();
        Ok(listed.turns.into_iter().map(Into::into).collect())
    }
}

impl MetricsReader {
    /// What the workspace's turns, or every workspace's, took, as the
    /// gateway's store sums them up: only turns since `since_ms` if given,
    /// with `recent` of the newest turns and slowest calls (0 for the
    /// store's default).
    pub async fn summarize(
        &self,
        since_ms: Option<u64>,
        recent: u32,
    ) -> Result<TurnsSummary, RecordError> {
        let request = gw::SummarizeTurnsRequest {
            agent: self.gateway.agent().to_owned(),
            workspace: self.workspace.clone(),
            every_workspace: self.workspace.is_none(),
            since_ms,
            recent,
        };
        let summary = self.client().summarize(request).await?.into_inner();
        Ok(summary.into())
    }
}
