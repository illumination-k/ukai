//! A secretary agent's view of the other workspaces (see "秘書" in
//! `docs/design.md`): what a relay answers about its sessions at
//! [`SESSIONS_PATH`](ukai_domain::secretary::SESSIONS_PATH), which the gateway reads, and [`SecretaryEndpoint`],
//! the secretary pod's client of the gateway's `WorkspaceSecretary`, and
//! [`OverviewEndpoint`], the app's view of the same through `Agents`, for
//! the secretary pane. [`marked`](ukai_domain::secretary::marked) is how a secretary's prompt reads in the
//! session it goes to, and [`unmarked`](ukai_domain::secretary::unmarked) how the app tells it apart.

use std::time::Duration;

use ukai_acp::ResolveError;
use ukai_config::{AgentSpec, Source};
use ukai_domain::secretary::RunningWorkspace;
use ukai_proto::gateway::v1 as gw;

use crate::gateway::AgentEndpoint;
use crate::grpc::Channel;

/// How long a start may take: the gateway may have to start the pod, which
/// can mean pulling its image and cloning.
const START_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, thiserror::Error)]
pub enum SecretaryError {
    /// The gateway or relay does not have what was named.
    #[error("{0}")]
    NotFound(String),
    /// Not now: the workspace is not running, or the session's turn is.
    #[error("{0}")]
    NotNow(String),
    #[error("{0}")]
    Refused(String),
    #[error("cannot reach the gateway: {0}")]
    Failed(String),
}

impl From<tonic::Status> for SecretaryError {
    fn from(status: tonic::Status) -> Self {
        let message = status.message().to_owned();
        match status.code() {
            tonic::Code::NotFound => Self::NotFound(message),
            tonic::Code::FailedPrecondition => Self::NotNow(message),
            tonic::Code::PermissionDenied | tonic::Code::InvalidArgument => Self::Refused(message),
            _ => Self::Failed(message),
        }
    }
}

/// The gateway's `WorkspaceSecretary`, from a secretary's pod.
#[derive(Debug, Clone)]
pub struct SecretaryEndpoint {
    gateway: AgentEndpoint,
}

type Client = gw::workspace_secretary_client::WorkspaceSecretaryClient<Channel>;

impl SecretaryEndpoint {
    /// The gateway at `gateway` (e.g. `http://ukai-gateway`), with the
    /// relay's `token`.
    pub fn for_workspace(gateway: &str, token: &str) -> Result<Self, ResolveError> {
        Ok(Self {
            gateway: AgentEndpoint::for_workspace(gateway, token, START_TIMEOUT)?,
        })
    }

    fn client(&self) -> Client {
        Client::new(self.gateway.channel())
    }

    pub async fn list(&self) -> Result<Vec<gw::RunningWorkspace>, SecretaryError> {
        Ok(self
            .client()
            .list_workspaces(gw::ListWorkspacesRequest {})
            .await?
            .into_inner()
            .workspaces)
    }

    pub async fn read(
        &self,
        session: gw::SessionAddress,
        limit: u32,
    ) -> Result<Vec<gw::TranscriptEntry>, SecretaryError> {
        Ok(self
            .client()
            .read_session(gw::ReadSessionRequest {
                session: Some(session),
                limit,
            })
            .await?
            .into_inner()
            .entries)
    }

    pub async fn prompt(
        &self,
        session: gw::SessionAddress,
        prompt: &str,
    ) -> Result<(), SecretaryError> {
        self.client()
            .prompt_session(gw::PromptSessionRequest {
                session: Some(session),
                prompt: prompt.to_owned(),
            })
            .await?;
        Ok(())
    }

    /// The new session's id.
    pub async fn start(
        &self,
        agent: &str,
        workspace: gw::Workspace,
        prompt: &str,
    ) -> Result<String, SecretaryError> {
        Ok(self
            .client()
            .start_session(gw::StartSessionRequest {
                agent: agent.to_owned(),
                workspace: Some(workspace),
                prompt: prompt.to_owned(),
            })
            .await?
            .into_inner()
            .session)
    }

    /// Every agent's schedules.
    pub async fn schedules(&self) -> Result<Vec<gw::ScheduleInfo>, SecretaryError> {
        Ok(self
            .client()
            .list_schedules(gw::ListAllSchedulesRequest {})
            .await?
            .into_inner()
            .schedules)
    }

    /// Create a schedule of `agent` (`id` empty) or replace the spec of its
    /// schedule `id`: the saved schedule, or every reason it was refused.
    pub async fn save_schedule(
        &self,
        agent: &str,
        id: &str,
        spec: gw::ScheduleSpec,
    ) -> Result<gw::ScheduleChange, SecretaryError> {
        let mut client = self.client();
        let change = if id.is_empty() {
            client
                .create_schedule(gw::CreateScheduleRequest {
                    agent: agent.to_owned(),
                    spec: Some(spec),
                })
                .await?
        } else {
            client
                .update_schedule(gw::UpdateScheduleRequest {
                    agent: agent.to_owned(),
                    id: id.to_owned(),
                    spec: Some(spec),
                })
                .await?
        };
        Ok(change.into_inner())
    }

    pub async fn delete_schedule(&self, agent: &str, id: &str) -> Result<(), SecretaryError> {
        self.client()
            .delete_schedule(gw::ScheduleRequest {
                agent: agent.to_owned(),
                id: id.to_owned(),
            })
            .await?;
        Ok(())
    }
}

/// How long the overview may take: the gateway asks every relay, each
/// within 5 seconds, at once.
const OVERVIEW_TIMEOUT: Duration = Duration::from_secs(15);

/// The running workspaces of a gateway agent's gateway, for the app
/// (`Agents.Workspaces`, with the gateway's token).
#[derive(Debug, Clone)]
pub struct OverviewEndpoint {
    gateway: AgentEndpoint,
}

impl OverviewEndpoint {
    /// The gateway of `spec`, or `None` when it is not a gateway agent.
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
    ) -> Result<Option<Self>, ResolveError> {
        Ok(AgentEndpoint::resolve(spec, lookup, OVERVIEW_TIMEOUT)?.map(|gateway| Self { gateway }))
    }

    pub async fn list(&self) -> Result<Vec<RunningWorkspace>, SecretaryError> {
        Ok(gw::agents_client::AgentsClient::new(self.gateway.channel())
            .workspaces(gw::ListWorkspacesRequest {})
            .await?
            .into_inner()
            .workspaces
            .into_iter()
            .map(Into::into)
            .collect())
    }
}
