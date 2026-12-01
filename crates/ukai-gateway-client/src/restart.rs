//! Restarting a gateway agent's workspace pod, so that its command fetches
//! the agent's latest release again (see `ukai_acp::updates`).

use std::time::Duration;

use ukai_acp::{PaneWorkspace, ResolveError};
use ukai_config::{AgentSpec, Source};
use ukai_proto::gateway::v1 as gw;
use ukai_proto::gateway::v1::agents_client::AgentsClient;

use crate::gateway::AgentEndpoint;
use crate::grpc::{self, Failure};

const RESTART_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum RestartError {
    #[error("cannot reach the gateway: {0}")]
    Unreachable(String),
    #[error("{0}")]
    Failed(String),
}

impl From<Failure> for RestartError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Unreachable(why) => Self::Unreachable(why),
            Failure::Denied(why) => Self::Failed(format!("the gateway refused: {why}")),
            other => Self::Failed(other.into_message()),
        }
    }
}

grpc::from_status!(RestartError);

/// Where a gateway agent's workspace pod is restarted (the gateway's
/// `ukai.gateway.v1.Agents.Restart`): it stops the pod, and the next
/// connection starts a fresh one.
#[derive(Debug, Clone)]
pub struct RestartEndpoint {
    agent: AgentEndpoint,
    workspace: gw::Workspace,
}

impl RestartEndpoint {
    /// The restart endpoint of `workspace` for `spec`, or `None` when the
    /// agent is not a gateway agent.
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        workspace: Option<&PaneWorkspace>,
    ) -> Result<Option<Self>, ResolveError> {
        let found = AgentEndpoint::resolve_in(spec, lookup, workspace, RESTART_TIMEOUT)?;
        Ok(found.map(|(agent, workspace)| Self { agent, workspace }))
    }

    pub async fn restart(&self) -> Result<(), RestartError> {
        let request = gw::RestartRequest {
            agent: self.agent.agent().to_owned(),
            workspace: Some(self.workspace.clone()),
        };
        AgentsClient::new(self.agent.channel())
            .restart(request)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ukai_config::WorkspaceScope;

    use super::*;

    #[test]
    fn restarts_next_to_the_gateway_acp_endpoint() {
        let spec = AgentSpec::Gateway {
            url: "wss://gw.example.com/agents/a/acp".into(),
            headers: BTreeMap::new(),
            workspace: WorkspaceScope::Shared,
        };
        let endpoint = RestartEndpoint::resolve(&spec, |_, _| None, None)
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("a gateway agent restarts"));
        assert_eq!(endpoint.agent.agent(), "a");
        assert_eq!(endpoint.workspace.scope(), gw::WorkspaceScope::Shared);
    }

    #[test]
    fn only_gateway_agents_restart_through_an_endpoint() {
        let spec = AgentSpec::Stdio {
            command: "agent".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        assert!(matches!(
            RestartEndpoint::resolve(&spec, |_, _| None, None),
            Ok(None)
        ));
    }
}
