//! A shell in the checkout an agent works in, for the terminal pane.
//!
//! A local agent's checkout is the project root: the shell runs here, on a
//! pseudo-terminal (`ukai_workspace::terminal`). A gateway agent's is in its
//! pod: the relay there serves [`TERMINAL_PATH`] with the same shell, and the
//! gateway passes the WebSocket through per workspace, as it does a port's
//! (`crate::ports`).
//!
//! On that WebSocket, binary frames are the terminal's bytes both ways, and
//! text frames are [`Control`] messages: the client resizes the terminal,
//! and the server says the shell exited before it closes. The size it starts
//! with is in the query (`?cols=&rows=`).

use std::path::{Path, PathBuf};

use futures::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use ukai_acp::{PaneWorkspace, ResolveError};
use ukai_config::{AgentSpec, Source};
use ukai_domain::terminal::{Control, Size, TERMINAL_PATH};
use ukai_workspace::terminal::Input;
pub use ukai_workspace::terminal::{Terminal, TerminalEvent};

use crate::gateway::{ResolvedAgent, endpoint_base};
use crate::ports::{UpgradeError, upgrade};

/// Where a terminal's shell runs.
#[derive(Debug, Clone)]
pub enum TerminalPlace {
    /// In this directory, on this machine.
    Local(PathBuf),
    /// In a gateway agent's workspace, in its pod.
    Gateway(TerminalEndpoint),
}

impl TerminalPlace {
    /// Where a terminal of `spec`'s checkout runs: in `root` for a local
    /// agent, in `workspace` for a gateway agent. `None` for a gateway URL
    /// that names no agent.
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        workspace: Option<&PaneWorkspace>,
        root: &Path,
    ) -> Result<Option<Self>, ResolveError> {
        if !matches!(spec, AgentSpec::Gateway { .. }) {
            return Ok(Some(Self::Local(root.to_owned())));
        }
        Ok(TerminalEndpoint::resolve(spec, lookup, workspace)?.map(Self::Gateway))
    }
}

/// Start a shell at `place`, `size` large. Its output, and how it ends,
/// arrive on the receiver; the [`Terminal`] types into it.
pub fn open(
    place: TerminalPlace,
    size: Size,
) -> (Terminal, mpsc::UnboundedReceiver<TerminalEvent>) {
    let endpoint = match place {
        TerminalPlace::Local(root) => return ukai_workspace::terminal::open(root, size),
        TerminalPlace::Gateway(endpoint) => endpoint,
    };
    let (terminal, input) = Terminal::channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    let size = size.clamped();
    tokio::spawn(async move {
        if let Some(end) = run_remote(&endpoint, size, input, &events).await {
            let _ = events.send(end);
        }
    });
    (terminal, events_rx)
}

/// Carry a workspace's terminal over its WebSocket until the shell exits,
/// the connection ends, or the [`Terminal`] is dropped.
async fn run_remote(
    endpoint: &TerminalEndpoint,
    size: Size,
    mut input: mpsc::UnboundedReceiver<Input>,
    events: &mpsc::UnboundedSender<TerminalEvent>,
) -> Option<TerminalEvent> {
    let ws = match endpoint.connect(size).await {
        Ok(ws) => ws,
        Err(error) => return Some(TerminalEvent::Failed(error.to_string())),
    };
    let (mut tx, mut rx) = ws.split();
    let mut exited = None;
    loop {
        tokio::select! {
            command = input.recv() => {
                let message = match command {
                    Some(Input::Bytes(bytes)) => Message::binary(bytes),
                    Some(Input::Resize(size)) => match serde_json::to_string(&Control::Resize(size)) {
                        Ok(text) => Message::text(text),
                        Err(_) => continue,
                    },
                    None => {
                        let _ = tx.send(Message::Close(None)).await;
                        return None;
                    }
                };
                if let Err(error) = tx.send(message).await {
                    return Some(TerminalEvent::Failed(format!(
                        "lost the workspace's terminal: {error}"
                    )));
                }
            }
            message = rx.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if events.send(TerminalEvent::Output(bytes.to_vec())).is_err() {
                        let _ = tx.send(Message::Close(None)).await;
                        return None;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if let Ok(Control::Exit { code }) = serde_json::from_str(&text) {
                        exited = Some(code);
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    return Some(TerminalEvent::Failed(format!(
                        "lost the workspace's terminal: {error}"
                    )));
                }
            },
        }
    }
    Some(match exited {
        Some(code) => TerminalEvent::Exited(code),
        None => TerminalEvent::Failed("the workspace closed the terminal".to_owned()),
    })
}

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("cannot reach the gateway: {0}")]
    Unreachable(String),
    #[error("the agent's workspace is not running. Open the agent to start it.")]
    NotRunning,
    #[error("the gateway answered {0}")]
    Status(u16),
}

/// Where a gateway agent's workspace opens a terminal: its endpoint, with the
/// agent's headers and the pane's workspace among them.
#[derive(Debug, Clone)]
pub struct TerminalEndpoint {
    /// No total timeout, which would cut a terminal that outlives it.
    client: reqwest::Client,
    base: String,
}

impl TerminalEndpoint {
    /// The terminal of `workspace` for `spec`, or `None` when the agent is
    /// not a gateway agent.
    pub fn resolve(
        spec: &AgentSpec,
        lookup: impl Fn(Source, &str) -> Option<String> + Copy,
        workspace: Option<&PaneWorkspace>,
    ) -> Result<Option<Self>, ResolveError> {
        let Some(agent) = ResolvedAgent::resolve(spec, lookup)? else {
            return Ok(None);
        };
        let Some(base) = endpoint_base(&agent.gateway.url, TERMINAL_PATH) else {
            return Ok(None);
        };
        let client = agent
            .gateway
            .workspace_client(workspace, |builder| builder)?;
        Ok(Some(Self { client, base }))
    }

    fn url(&self, size: Size) -> String {
        format!("{}?cols={}&rows={}", self.base, size.cols, size.rows)
    }

    /// A shell in the workspace's checkout, `size` large, as a WebSocket.
    pub async fn connect(
        &self,
        size: Size,
    ) -> Result<WebSocketStream<reqwest::Upgraded>, TerminalError> {
        upgrade(&self.client, &self.url(size))
            .await
            .map_err(|error| match error {
                UpgradeError::Unreachable(why) => TerminalError::Unreachable(why),
                UpgradeError::Status(404 | 410) => TerminalError::NotRunning,
                UpgradeError::Status(status) => TerminalError::Status(status),
            })
    }
}

#[cfg(test)]
mod tests;
