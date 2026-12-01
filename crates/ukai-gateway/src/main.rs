//! `ukai-gateway`: one endpoint in a namespace for the agents in its
//! `gateway.toml`. `GET /agents/<id>/acp` upgrades to ACP's WebSocket profile;
//! the gateway finds or starts that agent's pod for the workspace and relays
//! frames to the `ukai-relay` in it, which keeps sessions across connections.
//! While the pod starts, the client hears `_ukai/progress` notifications (and
//! `_ukai/heartbeat` while nothing changes, such as during a long image pull)
//! and its own messages wait.
//!
//! A client asks for a pod of a pane's own with the headers
//! `Ukai-Workspace-Scope: pod` and `Ukai-Workspace: <pane key>`; otherwise
//! every connection to an agent shares one workspace.
//!
//! `GET /agents/<id>/reports` and `/agents/<id>/reports/files/<path>` read
//! the reports that workspace's agent wrote, from the `ukai-relay` serving
//! them in its pod. Same token, same workspace headers; a report request
//! never starts a pod. With a bucket ([`archive`]), the gateway keeps a copy
//! of every running workspace's reports and answers from it once the pod is
//! gone. The listing says which sessions published each report
//! ([`reports`]). `DELETE /agents/<id>/reports/files/<path>` deletes one
//! report, from the pod's checkout and from that copy.
//!
//! `GET /agents/<id>/forward/<port>` upgrades to a WebSocket carrying one
//! TCP connection to a port in that workspace's pod, through the pod's
//! `ukai-relay`. Like reports, it never starts a pod.
//!
//! `GET /agents/<id>/terminal?cols=&rows=` upgrades to a WebSocket carrying
//! a shell in that workspace's checkout (the relay's `/terminal`, see
//! `ukai_gateway_client::terminal`), for a terminal pane. It never starts a
//! pod either.
//!
//! The rest is request and answer, served as gRPC and gRPC-Web on the same
//! port ([`api`], `ukai.gateway.v1`): `Agents` lists the agents and restarts
//! a workspace (stopping its pod, so the next connection starts a fresh
//! one, e.g. to pick up a newer agent release); `Ports` lists what listens
//! in a workspace's pod and the previews its agent asked for; `Flows` reads
//! the runs of the ayaito flows its agent started there, and passes messages
//! to their agents; `Files` and
//! `Commands` list the files of its checkout and run the user's commands
//! there, through the pod's relay, for the composer's `@` and `!`; `Schedules`
//! keeps the agent's [`schedules`], commands and prompts the gateway runs on
//! a cron pattern, in a workspace of each schedule's own, or, for a
//! [`heartbeat`], in the agent's standing session. These name the
//! workspace in the request rather than in headers.
//!
//! `ukai.gateway.v1.Knowledge` (gRPC and gRPC-Web, on the same port) is the
//! knowledge of an agent's scope (its project in `gateway.toml`, else its
//! repository): notes kept outside the repositories by `ukai-store`,
//! which the gateway asks on behalf of whoever it finds is asking
//! ([`knowledge`]). Agent pods reach their own scope's at
//! `WorkspaceKnowledge`, with their relay's token instead of the gateway's;
//! they cannot review. They publish the reports their sessions write at
//! `WorkspaceReports` likewise ([`reports`]), kept by `ukai-store` too, and
//! what each turn of their sessions took at `WorkspaceMetrics` ([`metrics`]). A
//! secretary agent's pod reads and prompts the other workspaces' sessions at
//! `WorkspaceSecretary` ([`secretary`]).
//!
//! Environment:
//! - `UKAI_GATEWAY_CONFIG`: path of `gateway.toml` (default `/etc/ukai/gateway.toml`)
//! - `UKAI_GATEWAY_LISTEN`: address to serve (default `0.0.0.0:8080`)
//! - `UKAI_GATEWAY_TOKEN`: if set, clients must send `Authorization: Bearer <it>`
//! - `UKAI_RELAY_IMAGE`: image whose `/usr/local/bin/ukai-relay` agent pods
//!   run; the gateway's own image (read from its pod, `HOSTNAME`) when unset
//! - `UKAI_STORE_URL`: `ukai-store`, which keeps the notes and who
//!   published which report (`http://ukai-store:50051` in
//!   `deploy/gateway`); without it the gateway keeps neither, and agent
//!   pods are not offered them
//! - `UKAI_STORE_TOKEN`: the token `ukai-store` answers; the store needs
//!   it too
//! - `UKAI_GATEWAY_INTERNAL_URL`: where agent pods reach the gateway for the
//!   store (default `http://ukai-gateway`, the Service in `deploy/gateway`)
//! - `UKAI_REPORTS_BUCKET`: the S3 bucket keeping a copy of the workspaces'
//!   reports ([`archive`]), reached as the `AWS_*` variables say
//!   (`AWS_ENDPOINT`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`,
//!   `AWS_REGION`); without it no copy is kept
//!
//! Each agent runs in a Job per workspace, in the gateway's namespace, with
//! nothing installed cluster-side: no CRD, no PersistentVolumeClaim of its
//! own. [`job`] builds the Job from the config without touching the cluster;
//! [`cluster`] finds or creates it and waits for its pod.

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;

use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures::StreamExt;
use tokio_tungstenite::tungstenite;
mod access;
mod api;
mod archive;
mod bridge;
mod cluster;
mod config;
mod heartbeat;
mod job;
mod knowledge;
mod metrics;
mod reports;
mod schedules;
mod secretary;
mod store_client;

use crate::archive::Archive;
use crate::bridge::{connect_relay_url, pump, relay};
use crate::cluster::{Cluster, RelayEndpoint};
use crate::config::KubernetesAgent;
use crate::job::{Plan, Runtime};
use crate::knowledge::KnowledgeClient;
use crate::schedules::Scheduler;

struct Gateway {
    agents: BTreeMap<String, KubernetesAgent>,
    cluster: Cluster,
    user: String,
    runtime: Runtime,
    token: Option<String>,
    schedules: Scheduler,
    /// `ukai-store`'s notes, when the gateway is given one.
    knowledge: Option<KnowledgeClient>,
    /// `ukai-store`'s record of who published which report, likewise.
    reports: Option<reports::ReportsClient>,
    /// `ukai-store`'s turns of the workspaces' sessions, likewise.
    metrics: Option<metrics::MetricsClient>,
    /// The copy of the workspaces' reports, when there is a bucket for it.
    archive: Option<Arc<Archive>>,
    /// The agent pods' addresses, which the person's side refuses.
    agent_pods: access::AgentPods,
    /// For asking the pods' relays.
    http: reqwest::Client,
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ukai_gateway=info".into()),
        )
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let path = env("UKAI_GATEWAY_CONFIG").unwrap_or_else(|| "/etc/ukai/gateway.toml".to_owned());
    let src = std::fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?;
    let config = config::parse(&src).map_err(|error| format!("{path}: {error}"))?;
    let listen = env("UKAI_GATEWAY_LISTEN").unwrap_or_else(|| "0.0.0.0:8080".to_owned());

    let cluster = Cluster::infer().await?;
    let relay_image = match env("UKAI_RELAY_IMAGE") {
        Some(image) => image,
        None => {
            let pod = env("HOSTNAME").ok_or("set UKAI_RELAY_IMAGE or HOSTNAME")?;
            cluster
                .container_image(&pod)
                .await?
                .ok_or("UKAI_RELAY_IMAGE is not set and the gateway pod has no image")?
        }
    };
    let knowledge_url = env("UKAI_STORE_URL");
    let (knowledge, publications, turns) = match (&knowledge_url, env("UKAI_STORE_TOKEN")) {
        (Some(url), Some(token)) => {
            let store = |error| format!("UKAI_STORE_URL: {error}");
            (
                Some(KnowledgeClient::new(url, &token).map_err(store)?),
                Some(reports::ReportsClient::new(url, &token).map_err(store)?),
                Some(metrics::MetricsClient::new(url, &token).map_err(store)?),
            )
        }
        (Some(_), None) => {
            tracing::warn!("UKAI_STORE_URL is set without UKAI_STORE_TOKEN; keeping no store");
            (None, None, None)
        }
        (None, _) => (None, None, None),
    };
    // Agent pods are told where the gateway is only when it keeps a store.
    let gateway_url = knowledge.as_ref().map(|_| {
        env("UKAI_GATEWAY_INTERNAL_URL").unwrap_or_else(|| "http://ukai-gateway".to_owned())
    });
    let user = cluster.whoami().await?;
    tracing::info!(namespace = cluster.namespace(), %user, %relay_image, ?gateway_url, knowledge = ?knowledge.as_ref().and(knowledge_url.as_ref()), agents = ?config.agents.keys().collect::<Vec<_>>(), "gateway starting");
    let archive = match env("UKAI_REPORTS_BUCKET") {
        Some(bucket) => {
            let archive = Archive::connect(&bucket)
                .await
                .map_err(|error| format!("UKAI_REPORTS_BUCKET {bucket}: {error}"))?;
            tracing::info!(%bucket, "keeping a copy of the workspaces' reports");
            Some(Arc::new(archive))
        }
        None => None,
    };
    let (schedules, saver) = Scheduler::load(&cluster).await?;
    let gateway = Arc::new(Gateway {
        agents: config.agents,
        cluster,
        user,
        runtime: Runtime {
            relay_image,
            gateway_url,
        },
        token: env("UKAI_GATEWAY_TOKEN"),
        schedules,
        knowledge,
        reports: publications,
        metrics: turns,
        archive,
        agent_pods: access::AgentPods::default(),
        http: reqwest::Client::new(),
    });
    if let Some(archive) = &gateway.archive {
        tokio::spawn(archive::run(archive.clone(), gateway.cluster.clone()));
    }
    tokio::spawn(saver.run(gateway.clone()));
    tokio::spawn(schedules::tick(gateway.clone()));
    let router = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/agents/{id}/acp", get(connect))
        .route("/agents/{id}/reports", get(reports::http::reports))
        .route(
            "/agents/{id}/reports/files/{*path}",
            get(reports::http::reports).delete(reports::http::remove_report),
        )
        .route("/agents/{id}/forward/{port}", get(forward))
        .route("/agents/{id}/terminal", get(terminal))
        .with_state(gateway.clone())
        .merge(grpc(gateway.clone()))
        // The gRPC routes come with a fallback answering every other path
        // with UNIMPLEMENTED as HTTP 200; a path nothing serves is a 404.
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(gateway, access::guard));
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    tracing::info!(%listen, "serving");
    // The peer's address is how `access::guard` tells an agent pod.
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

/// The gateway's gRPC services, each answering gRPC and gRPC-Web on the
/// same port as everything else: the app speaks gRPC-Web, which passes
/// HTTP/1.1 proxies such as IAP.
fn grpc(gateway: Arc<Gateway>) -> Router {
    /// Room for the rest of an upload's message around the file.
    const UPLOAD_OVERHEAD: usize = 64 * 1024;

    use tonic_web::GrpcWebLayer;
    use tower::Layer;
    use ukai_proto::gateway::v1::agents_server::AgentsServer;
    use ukai_proto::gateway::v1::commands_server::CommandsServer;
    use ukai_proto::gateway::v1::files_server::FilesServer;
    use ukai_proto::gateway::v1::flows_server::FlowsServer;
    use ukai_proto::gateway::v1::knowledge_server::KnowledgeServer;
    use ukai_proto::gateway::v1::metrics_server::MetricsServer;
    use ukai_proto::gateway::v1::ports_server::PortsServer;
    use ukai_proto::gateway::v1::schedules_server::SchedulesServer;
    use ukai_proto::gateway::v1::workspace_knowledge_server::WorkspaceKnowledgeServer;
    use ukai_proto::gateway::v1::workspace_metrics_server::WorkspaceMetricsServer;
    use ukai_proto::gateway::v1::workspace_reports_server::WorkspaceReportsServer;
    use ukai_proto::gateway::v1::workspace_secretary_server::WorkspaceSecretaryServer;

    let web = GrpcWebLayer::new();
    let api = api::Api {
        gateway: gateway.clone(),
    };
    tonic::service::Routes::new(web.layer(KnowledgeServer::new(knowledge::ClientKnowledge {
        gateway: gateway.clone(),
    })))
    .add_service(
        web.layer(WorkspaceKnowledgeServer::new(knowledge::PodKnowledge {
            gateway: gateway.clone(),
        })),
    )
    .add_service(web.layer(WorkspaceReportsServer::new(reports::PodReports {
        gateway: gateway.clone(),
    })))
    .add_service(web.layer(WorkspaceMetricsServer::new(metrics::PodMetrics {
        gateway: gateway.clone(),
    })))
    .add_service(
        web.layer(WorkspaceSecretaryServer::new(secretary::PodSecretary {
            gateway,
        })),
    )
    .add_service(web.layer(AgentsServer::new(api.clone())))
    .add_service(web.layer(PortsServer::new(api.clone())))
    .add_service(web.layer(FlowsServer::new(api.clone())))
    .add_service(web.layer(MetricsServer::new(api.clone())))
    .add_service(
        web.layer(
            // An upload carries a file, past tonic's 4 MiB of a message.
            FilesServer::new(api.clone()).max_decoding_message_size(
                ukai_domain::checkout::MAX_UPLOAD_BYTES + UPLOAD_OVERHEAD,
            ),
        ),
    )
    .add_service(web.layer(CommandsServer::new(api.clone())))
    .add_service(web.layer(SchedulesServer::new(api)))
    .prepare()
    .into_axum_router()
}

async fn connect(
    State(gateway): State<Arc<Gateway>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let plan = match workspace_plan(&gateway, &id, &headers) {
        Ok(plan) => plan,
        Err(denial) => return denial.into_response(),
    };
    upgrade.on_upgrade(move |socket| async move {
        if let Err(error) = relay(&gateway, plan, socket).await {
            tracing::warn!(agent = %id, %error, "connection ended with an error");
        }
    })
}

/// The workspace a request asks for, resolved as for `/acp` and with the
/// same token, or why it may not.
fn workspace_plan(
    gateway: &Gateway,
    id: &str,
    headers: &HeaderMap,
) -> Result<Plan, access::Denial> {
    access::authorize(gateway, headers)?;
    access::plan(gateway, id, access::pane_of_headers(headers)?.as_deref())
}

/// The relay of the running pod of the workspace a request asks for, with a
/// workspace that is not running being 410.
async fn serving_relay(
    gateway: &Gateway,
    id: &str,
    headers: &HeaderMap,
) -> Result<RelayEndpoint, Response> {
    let plan = workspace_plan(gateway, id, headers).map_err(IntoResponse::into_response)?;
    access::running_relay(gateway, &plan)
        .await
        .map_err(IntoResponse::into_response)?
        .ok_or_else(gone)
}

/// `GET /agents/<id>/forward/<port>`: one TCP connection to `port` in the
/// workspace's pod, as a WebSocket. The relay is reached before the client
/// is upgraded, so a port nothing listens on is the relay's 502 rather than
/// a socket that closes at once.
async fn forward(
    State(gateway): State<Arc<Gateway>>,
    Path((id, port)): Path<(String, u16)>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let endpoint = match serving_relay(&gateway, &id, &headers).await {
        Ok(endpoint) => endpoint,
        Err(response) => return response,
    };
    let upstream = match connect_relay_url(&endpoint.forward_url(port), &endpoint.token).await {
        Ok(upstream) => upstream,
        Err(tungstenite::Error::Http(response)) => {
            return StatusCode::from_u16(response.status().as_u16())
                .unwrap_or(StatusCode::BAD_GATEWAY)
                .into_response();
        }
        Err(error) => {
            tracing::warn!(agent = %id, port, %error, "cannot reach the workspace's relay");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    upgrade.on_upgrade(move |socket| async move {
        let (client_tx, client_rx) = socket.split();
        let (relay_tx, relay_rx) = upstream.split();
        if let Err(error) = pump(client_tx, client_rx, relay_tx, relay_rx).await {
            tracing::debug!(agent = %id, port, %error, "a forwarded connection ended with an error");
        }
    })
}

/// `GET /agents/<id>/terminal`: a shell in the checkout of the workspace's
/// pod, as a WebSocket passed through to the relay's. The relay is reached
/// before the client is upgraded, so a failure there is a status the client
/// can show rather than a socket that closes at once.
async fn terminal(
    State(gateway): State<Arc<Gateway>>,
    Path(id): Path<String>,
    size: Result<Query<ukai_domain::terminal::Size>, QueryRejection>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let size = size.map(|Query(size)| size).unwrap_or_default().clamped();
    let endpoint = match serving_relay(&gateway, &id, &headers).await {
        Ok(endpoint) => endpoint,
        Err(response) => return response,
    };
    let upstream = match connect_relay_url(&endpoint.terminal_url(size), &endpoint.token).await {
        Ok(upstream) => upstream,
        Err(tungstenite::Error::Http(response)) => {
            return StatusCode::from_u16(response.status().as_u16())
                .unwrap_or(StatusCode::BAD_GATEWAY)
                .into_response();
        }
        Err(error) => {
            tracing::warn!(agent = %id, %error, "cannot reach the workspace's relay");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    upgrade.on_upgrade(move |socket| async move {
        let (client_tx, client_rx) = socket.split();
        let (relay_tx, relay_rx) = upstream.split();
        if let Err(error) = pump(client_tx, client_rx, relay_tx, relay_rx).await {
            tracing::debug!(agent = %id, %error, "a terminal ended with an error");
        }
    })
}

/// A workspace that is not running: there is nothing to read, and a report
/// request must not bring its pod back.
fn gone() -> Response {
    (
        StatusCode::GONE,
        "the agent's workspace is not running; open the agent to start it",
    )
        .into_response()
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::none(None, None, Ok(None))]
    #[case::shared(Some("shared"), Some("k1"), Ok(None))]
    #[case::pod(Some("pod"), Some("0f3a-b_c"), Ok(Some("0f3a-b_c".to_owned())))]
    #[case::pod_without_key(Some("pod"), None, Err(()))]
    #[case::bad_key(Some("pod"), Some("../etc"), Err(()))]
    #[case::bad_scope(Some("tab"), Some("k1"), Err(()))]
    fn reads_the_panes_workspace(
        #[case] scope: Option<&'static str>,
        #[case] key: Option<&'static str>,
        #[case] expected: Result<Option<String>, ()>,
    ) {
        let mut headers = HeaderMap::new();
        if let Some(scope) = scope {
            headers.insert("ukai-workspace-scope", HeaderValue::from_static(scope));
        }
        if let Some(key) = key {
            headers.insert("ukai-workspace", HeaderValue::from_static(key));
        }
        assert_eq!(access::pane_of_headers(&headers).map_err(drop), expected);
    }
}
