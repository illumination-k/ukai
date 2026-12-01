//! A gateway agent's declaration as the endpoints next to its `/acp` read
//! it: the URL with its references expanded, clients that send the agent's
//! headers, and [`AgentEndpoint`], the agent as the gateway's gRPC services
//! reach it, which every client of those services is built on.

use std::collections::BTreeMap;
use std::time::Duration;

use ukai_acp::{PaneWorkspace, ResolveError, header_map, workspace_headers};
use ukai_config::{AgentSpec, Source, WorkspaceScope};
use ukai_proto::gateway::v1 as gw;

use crate::grpc::{self, Channel};

/// A declared gateway agent.
pub(crate) struct Gateway<'a, L> {
    /// The agent's `/acp` URL, its references expanded.
    pub url: String,
    headers: &'a BTreeMap<String, String>,
    default_scope: WorkspaceScope,
    lookup: L,
}

impl<'a, L: Fn(Source, &str) -> Option<String> + Copy> Gateway<'a, L> {
    /// `spec`, or `None` when it is not a gateway agent.
    pub fn of(spec: &'a AgentSpec, lookup: L) -> Result<Option<Self>, ResolveError> {
        let AgentSpec::Gateway {
            url,
            headers,
            workspace,
        } = spec
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            url: ukai_config::interpolate(url, lookup)?,
            headers,
            default_scope: *workspace,
            lookup,
        }))
    }

    /// A client sending the agent's headers, built by `configure`.
    pub fn client(
        &self,
        configure: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
    ) -> Result<reqwest::Client, ResolveError> {
        self.build(&[], configure)
    }

    /// [`Self::client`], also naming `pane`'s workspace as `/acp` does.
    pub fn workspace_client(
        &self,
        pane: Option<&PaneWorkspace>,
        configure: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
    ) -> Result<reqwest::Client, ResolveError> {
        self.build(&workspace_headers(pane, self.default_scope), configure)
    }

    /// The workspace a request about `pane` names in its message.
    pub fn workspace(&self, pane: Option<&PaneWorkspace>) -> gw::Workspace {
        grpc::workspace(pane, self.default_scope)
    }

    fn build(
        &self,
        extra: &[(&'static str, String)],
        configure: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
    ) -> Result<reqwest::Client, ResolveError> {
        let builder = reqwest::Client::builder().default_headers(header_map(
            self.headers,
            extra,
            self.lookup,
        )?);
        configure(builder)
            .build()
            .map_err(|error| ResolveError::Client(error.to_string()))
    }
}

/// A gateway agent as its gRPC services reach it: its declaration, and the
/// gateway's root and the agent's id read from its URL.
pub(crate) struct ResolvedAgent<'a, L> {
    pub gateway: Gateway<'a, L>,
    /// The gateway's root ([`grpc::agent_root`]).
    pub root: String,
    /// The agent's id.
    pub id: String,
}

impl<'a, L: Fn(Source, &str) -> Option<String> + Copy> ResolvedAgent<'a, L> {
    /// `spec`, or `None` when it is not a gateway agent or its URL names no
    /// agent.
    pub fn resolve(spec: &'a AgentSpec, lookup: L) -> Result<Option<Self>, ResolveError> {
        let Some(gateway) = Gateway::of(spec, lookup)? else {
            return Ok(None);
        };
        let Some((root, id)) = grpc::agent_root(&gateway.url) else {
            return Ok(None);
        };
        Ok(Some(Self { gateway, root, id }))
    }

    /// The gateway, called with the agent's headers, each call within
    /// `timeout`.
    pub fn channel(&self, timeout: Duration) -> Result<Channel, ResolveError> {
        let client = self.gateway.client(|builder| builder.timeout(timeout))?;
        Ok(grpc::channel(client, self.root.clone()))
    }

    /// The agent's [`AgentEndpoint`], each call within `timeout`.
    pub fn endpoint(&self, timeout: Duration) -> Result<AgentEndpoint, ResolveError> {
        Ok(AgentEndpoint {
            channel: self.channel(timeout)?,
            root: self.root.clone(),
            agent: self.id.clone(),
        })
    }
}

/// One agent of a gateway, as the gateway's gRPC services are called about
/// it: a person through a gateway agent's declaration ([`Self::resolve`]),
/// or an agent pod with its relay's token ([`Self::for_workspace`]).
#[derive(Debug, Clone)]
pub struct AgentEndpoint {
    channel: Channel,
    root: String,
    /// Empty when the gateway knows the caller by its token, or the call is
    /// about every agent.
    agent: String,
}

impl PartialEq for AgentEndpoint {
    /// Two are the same when they name the same agent of the same gateway;
    /// the channel behind them is interchangeable.
    fn eq(&self, other: &Self) -> bool {
        (&self.root, &self.agent) == (&other.root, &other.agent)
    }
}

impl Eq for AgentEndpoint {}

impl AgentEndpoint {
    /// `spec`'s agent, each call within `timeout`, or `None` when it is not
    /// a gateway agent or its URL names no agent.
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        timeout: Duration,
    ) -> Result<Option<Self>, ResolveError> {
        ResolvedAgent::resolve(spec, lookup)?
            .map(|agent| agent.endpoint(timeout))
            .transpose()
    }

    /// [`Self::resolve`], with the workspace a request about `pane` names.
    pub fn resolve_in(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        pane: Option<&PaneWorkspace>,
        timeout: Duration,
    ) -> Result<Option<(Self, gw::Workspace)>, ResolveError> {
        let Some(agent) = ResolvedAgent::resolve(spec, lookup)? else {
            return Ok(None);
        };
        Ok(Some((
            agent.endpoint(timeout)?,
            agent.gateway.workspace(pane),
        )))
    }

    /// What an agent pod uses: the gateway at `gateway` (e.g.
    /// `http://ukai-gateway`), asked with its relay's `token`, each call
    /// within `timeout`.
    pub fn for_workspace(
        gateway: &str,
        token: &str,
        timeout: Duration,
    ) -> Result<Self, ResolveError> {
        let (channel, root) = grpc::pod_channel(gateway, token, timeout)?;
        Ok(Self {
            channel,
            root,
            agent: String::new(),
        })
    }

    /// The gateway at `root`, through `client`, about every agent.
    pub(crate) fn gateway(client: reqwest::Client, root: String) -> Self {
        Self {
            channel: grpc::channel(client, root.clone()),
            root,
            agent: String::new(),
        }
    }

    /// The gateway's root, which tells gateways apart.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The agent's id; empty for [`Self::for_workspace`].
    pub fn agent(&self) -> &str {
        &self.agent
    }

    /// The gateway, for a generated client.
    pub(crate) fn channel(&self) -> Channel {
        self.channel.clone()
    }
}

/// A gateway agent's HTTP endpoint next to its `/acp` at `url`: `suffix` in
/// place of `/acp`. `None` for a URL whose scheme is not one a gateway
/// speaks.
pub fn endpoint_base(url: &str, suffix: &str) -> Option<String> {
    let (scheme, rest) = match url.split_once("://")? {
        ("ws", rest) => ("http", rest),
        ("wss", rest) => ("https", rest),
        // A gateway URL is validated to be ws:// or wss://; an http one
        // names the same endpoint.
        ("http", rest) => ("http", rest),
        ("https", rest) => ("https", rest),
        _ => return None,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix("/acp").unwrap_or(rest);
    let rest = rest.trim_end_matches('/');
    (!rest.is_empty()).then(|| format!("{scheme}://{rest}{suffix}"))
}
