//! The checkout an agent works in, as the user reaches it: its files, to
//! mention one with `@`, running a command in it with `!`, and its changes,
//! for the diff pane.
//!
//! A [`Checkout`] is where a pane's agent works. A local agent's checkout is
//! the project root, read and run here with `ukai_workspace::checkout`. A
//! gateway agent's is in its pod: the relay there answers
//! [`FILES_PATH`](ukai_domain::checkout::FILES_PATH),
//! [`RUN_PATH`](ukai_domain::checkout::RUN_PATH), and
//! [`DIFF_PATH`](ukai_domain::checkout::DIFF_PATH) with the same functions,
//! and the gateway passes them on as `ukai.gateway.v1.Files` and `Commands`
//! (gRPC-Web; see `crate::grpc`).
//!
//! A file the user attaches is on the user's machine, which a pod cannot
//! read, so it is uploaded there first ([`Checkout::upload`], the relay's
//! [`UPLOAD_PATH`](ukai_domain::checkout::UPLOAD_PATH) and
//! `ukai_workspace::checkout::store_upload`) and the prompt links the copy.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ukai_acp::{PaneWorkspace, ResolveError};
use ukai_config::{AgentSpec, Source};
use ukai_domain::checkout::{CheckoutDiff, CommandOutput, DiffBase, FileListing, RUN_TIMEOUT};
use ukai_domain::review::{AnnotateRequest, Review};
use ukai_proto::gateway::v1 as gw;
use ukai_proto::gateway::v1::commands_client::CommandsClient;
use ukai_proto::gateway::v1::files_client::FilesClient;
use ukai_workspace::checkout::{diff, list_files, run};

use crate::gateway::{AgentEndpoint, ResolvedAgent};
use crate::grpc::{self, Channel, Failure};

/// How long a listing may take through the gateway.
const LIST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum CheckoutError {
    #[error("cannot reach the gateway: {0}")]
    Unreachable(String),
    #[error("the agent's workspace is not running")]
    NotRunning,
    #[error("{0}")]
    Failed(String),
}

impl From<Failure> for CheckoutError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Unreachable(why) => Self::Unreachable(why),
            Failure::NotRunning => Self::NotRunning,
            other => Self::Failed(other.into_message()),
        }
    }
}

grpc::from_status!(CheckoutError);

/// Where a pane's agent works.
#[derive(Debug, Clone)]
pub enum Checkout {
    /// The project root on this machine.
    Local(PathBuf),
    /// A gateway agent's workspace, in its pod.
    Gateway(GatewayCheckout),
}

#[derive(Debug, Clone)]
pub struct GatewayCheckout {
    /// For listing: the agent's headers, and a timeout.
    list: AgentEndpoint,
    /// For commands and diffs: a timeout past the relay's own.
    run: Channel,
    workspace: gw::Workspace,
}

impl GatewayCheckout {
    fn agent(&self) -> String {
        self.list.agent().to_owned()
    }
}

impl Checkout {
    /// The checkout of `spec` working in `root` (local) or in `workspace`
    /// (gateway). `None` for a gateway URL that names no agent.
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        workspace: Option<&PaneWorkspace>,
        root: &Path,
    ) -> Result<Option<Self>, ResolveError> {
        if !matches!(spec, AgentSpec::Gateway { .. }) {
            return Ok(Some(Self::Local(root.to_owned())));
        }
        let Some(agent) = ResolvedAgent::resolve(spec, lookup)? else {
            return Ok(None);
        };
        Ok(Some(Self::Gateway(GatewayCheckout {
            list: agent.endpoint(LIST_TIMEOUT)?,
            run: agent.channel(RUN_TIMEOUT + LIST_TIMEOUT)?,
            workspace: agent.gateway.workspace(workspace),
        })))
    }

    pub async fn files(&self) -> Result<FileListing, CheckoutError> {
        match self {
            Self::Local(root) => {
                let root = root.clone();
                tokio::task::spawn_blocking(move || list_files(&root))
                    .await
                    .map_err(|error| CheckoutError::Failed(error.to_string()))
            }
            Self::Gateway(gateway) => {
                let request = gw::ListFilesRequest {
                    agent: gateway.agent(),
                    workspace: Some(gateway.workspace.clone()),
                };
                let listing = FilesClient::new(gateway.list.channel())
                    .list(request)
                    .await?
                    .into_inner();
                Ok(listing.into())
            }
        }
    }

    pub async fn diff(&self, base: DiffBase) -> Result<CheckoutDiff, CheckoutError> {
        match self {
            Self::Local(root) => diff(root, base).await.map_err(CheckoutError::Failed),
            Self::Gateway(gateway) => {
                let request = gw::DiffRequest {
                    agent: gateway.agent(),
                    workspace: Some(gateway.workspace.clone()),
                    base: gw::DiffBase::from(base).into(),
                };
                // A few git commands, which a large checkout makes slow.
                let diff = FilesClient::new(gateway.run.clone())
                    .diff(request)
                    .await
                    .map_err(|status| match status.code() {
                        // What the relay said of the checkout, word for word.
                        tonic::Code::Aborted => CheckoutError::Failed(status.message().to_owned()),
                        _ => status.into(),
                    })?
                    .into_inner();
                Ok(diff.into())
            }
        }
    }

    /// Reply to an annotation of the agent's review, or resolve or reopen
    /// it. Only a gateway workspace has a review to annotate.
    pub async fn annotate(&self, request: AnnotateRequest) -> Result<Review, CheckoutError> {
        let Self::Gateway(gateway) = self else {
            return Err(CheckoutError::Failed(
                "only a gateway agent's workspace keeps a review".to_owned(),
            ));
        };
        let request = gw::AnnotateRequest {
            agent: gateway.agent(),
            workspace: Some(gateway.workspace.clone()),
            id: request.id,
            reply: request.reply,
            resolved: request.resolved,
        };
        let review = FilesClient::new(gateway.list.channel())
            .annotate(request)
            .await
            .map_err(|status| match status.code() {
                // Why the relay refused it, word for word.
                tonic::Code::Aborted => CheckoutError::Failed(status.message().to_owned()),
                _ => status.into(),
            })?
            .into_inner();
        Ok(review.into())
    }

    /// Whether `other` is the same checkout, so switching the branch of one
    /// switches the other's too.
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(one), Self::Local(other)) => one == other,
            (Self::Gateway(one), Self::Gateway(other)) => {
                one.list.agent() == other.list.agent() && one.workspace == other.workspace
            }
            _ => false,
        }
    }

    /// Whether the agent works on another machine, where it cannot read
    /// this one's files.
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Gateway(_))
    }

    /// Put a file the user attached where the agent can read it, and answer
    /// its path there. Only a gateway workspace needs it: a local agent
    /// reads the file where it is.
    pub async fn upload(&self, name: &str, bytes: Vec<u8>) -> Result<String, CheckoutError> {
        let Self::Gateway(gateway) = self else {
            return Err(CheckoutError::Failed(
                "a local agent reads the file where it is".to_owned(),
            ));
        };
        let request = gw::UploadRequest {
            agent: gateway.agent(),
            workspace: Some(gateway.workspace.clone()),
            name: name.to_owned(),
            content: bytes,
        };
        let uploaded = FilesClient::new(gateway.run.clone())
            .upload(request)
            .await
            .map_err(|status| match status.code() {
                // Why it was refused, word for word.
                tonic::Code::Aborted | tonic::Code::InvalidArgument => {
                    CheckoutError::Failed(status.message().to_owned())
                }
                _ => status.into(),
            })?
            .into_inner();
        Ok(uploaded.path)
    }

    pub async fn run(&self, command: &str) -> Result<CommandOutput, CheckoutError> {
        match self {
            Self::Local(root) => run(root, command)
                .await
                .map_err(|error| CheckoutError::Failed(error.to_string())),
            Self::Gateway(gateway) => {
                let request = gw::RunCommandRequest {
                    agent: gateway.agent(),
                    workspace: Some(gateway.workspace.clone()),
                    command: command.to_owned(),
                };
                let output = CommandsClient::new(gateway.run.clone())
                    .run(request)
                    .await?
                    .into_inner();
                Ok(output.into())
            }
        }
    }
}
