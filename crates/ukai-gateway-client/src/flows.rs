//! Runs of [ayaito](https://github.com/illumination-k/ayaito) flows as a
//! pane reads them: [`Flows`] is the project's own on this machine, read
//! and started with `ukai_workspace::flows`, or a gateway agent's workspace,
//! whose relay does the same and the gateway passes on as
//! `ukai.gateway.v1.Flows` (gRPC-Web; see `crate::grpc`).

use std::path::PathBuf;
use std::time::Duration;

use ukai_acp::{PaneWorkspace, ResolveError};
use ukai_config::{AgentSpec, Source};
use ukai_domain::flow::{FlowListing, Order, Ordered, RunChunk};
use ukai_proto::gateway::v1 as gw;
use ukai_proto::gateway::v1::flows_client::FlowsClient;
pub use ukai_workspace::flows::FlowError;
use ukai_workspace::flows::{ORDER_TIMEOUT, Store, blocking, order};

use crate::gateway::AgentEndpoint;
use crate::grpc::{Channel, Failure};

/// How long a listing or a read may take.
const TIMEOUT: Duration = Duration::from_secs(20);

impl From<Failure> for FlowError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Unreachable(why) => Self::Unreachable(why),
            Failure::NotRunning => Self::NotRunning,
            other => Self::Failed(other.into_message()),
        }
    }
}

/// What a call to the gateway's `Flows` failed with.
fn failed(status: tonic::Status) -> FlowError {
    if status.code() == tonic::Code::Aborted {
        // What the relay said of the request, word for word.
        return FlowError::Refused(status.message().to_owned());
    }
    Failure::from(status).into()
}

/// Where a pane's flows run: where its agent works. Two are the same when
/// they reach the same checkout.
#[derive(Debug, Clone, PartialEq)]
pub enum Flows {
    /// The project root on this machine.
    Local(PathBuf),
    /// A gateway agent's workspace, in its pod.
    Gateway(GatewayFlows),
}

/// A gateway agent's workspace, as its flows are reached.
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayFlows {
    agent: AgentEndpoint,
    workspace: gw::Workspace,
}

impl GatewayFlows {
    fn client(&self) -> FlowsClient<Channel> {
        FlowsClient::new(self.agent.channel())
    }
}

impl Flows {
    /// The flows of `workspace` for the gateway agent `spec`; `None` for
    /// any other agent, whose flows are the project's own
    /// ([`Flows::Local`]).
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        workspace: Option<&PaneWorkspace>,
    ) -> Result<Option<Self>, ResolveError> {
        let found = AgentEndpoint::resolve_in(spec, lookup, workspace, TIMEOUT + ORDER_TIMEOUT)?;
        Ok(found.map(|(agent, workspace)| Self::Gateway(GatewayFlows { agent, workspace })))
    }

    pub async fn list(&self) -> Result<FlowListing, FlowError> {
        match self {
            Self::Local(root) => {
                let store = Store::of(root).await;
                blocking(move || Ok(store.list())).await
            }
            Self::Gateway(gateway) => {
                let request = gw::ListFlowsRequest {
                    agent: gateway.agent.agent().to_owned(),
                    workspace: Some(gateway.workspace.clone()),
                };
                let listing = gateway
                    .client()
                    .list(request)
                    .await
                    .map_err(failed)?
                    .into_inner();
                Ok(listing.into())
            }
        }
    }

    /// The graph of `run` and its events from `after` on.
    pub async fn read(&self, run: &str, after: u64) -> Result<RunChunk, FlowError> {
        match self {
            Self::Local(root) => {
                let store = Store::of(root).await;
                let run = run.to_owned();
                blocking(move || store.read(&run, after)).await
            }
            Self::Gateway(gateway) => {
                let request = gw::ReadFlowRequest {
                    agent: gateway.agent.agent().to_owned(),
                    workspace: Some(gateway.workspace.clone()),
                    run: run.to_owned(),
                    after,
                };
                let chunk = gateway
                    .client()
                    .read(request)
                    .await
                    .map_err(failed)?
                    .into_inner();
                Ok(chunk.into())
            }
        }
    }

    /// Tell `run` something; see [`Order`].
    pub async fn order(&self, run: &str, sent: Order) -> Result<Ordered, FlowError> {
        match self {
            Self::Local(root) => order(root, &Store::of(root).await, run, &sent).await,
            Self::Gateway(gateway) => {
                let request = gw::OrderFlowRequest {
                    agent: gateway.agent.agent().to_owned(),
                    workspace: Some(gateway.workspace.clone()),
                    run: run.to_owned(),
                    node: sent.node,
                    message: sent.message,
                };
                let ordered = gateway
                    .client()
                    .order(request)
                    .await
                    .map_err(failed)?
                    .into_inner();
                Ok(Ordered { said: ordered.said })
            }
        }
    }
}
