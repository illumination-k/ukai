//! The `/acp` WebSocket: bringing up the agent's pod while the client
//! waits, then passing frames both ways.

use axum::extract::ws::{Message, WebSocket};
use axum::http::header;
use futures::stream::{SplitSink, SplitStream};
use futures::{Sink, SinkExt, Stream, StreamExt};
use k8s_openapi::api::core::v1::Pod;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite};

use crate::cluster::RelayEndpoint;
use crate::job::Plan;
use crate::{BoxError, Gateway};

/// How often a client waiting on a pod hears that the gateway is still there.
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(20);

fn heartbeat() -> Message {
    let notification = json!({ "jsonrpc": "2.0", "method": "_ukai/heartbeat", "params": {} });
    Message::Text(notification.to_string().into())
}

fn progress(message: &str) -> Message {
    let notification = json!({
        "jsonrpc": "2.0",
        "method": "_ukai/progress",
        "params": { "message": message }
    });
    Message::Text(notification.to_string().into())
}

type ClientTx = SplitSink<WebSocket, Message>;
type ClientRx = SplitStream<WebSocket>;
type Upstream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Bring up the agent's pod while telling the client how it goes, then pass
/// frames both ways until either side closes.
pub(crate) async fn relay(
    gateway: &Gateway,
    plan: Plan,
    socket: WebSocket,
) -> Result<(), BoxError> {
    let (mut client_tx, mut client_rx) = socket.split();
    let Some((pod, waiting)) = prepare(gateway, &plan, &mut client_tx, &mut client_rx).await?
    else {
        return Ok(());
    };
    let (mut relay_tx, relay_rx) = connect_relay(&pod).await?.split();
    for message in waiting.into_iter().filter_map(to_relay) {
        relay_tx.send(message).await?;
    }
    pump(client_tx, client_rx, relay_tx, relay_rx).await
}

/// Wait for a ready pod, forwarding progress to the client and holding what
/// it sends meanwhile (usually `initialize`). `None` if the client leaves.
async fn prepare(
    gateway: &Gateway,
    plan: &Plan,
    client_tx: &mut ClientTx,
    client_rx: &mut ClientRx,
) -> Result<Option<(Pod, Vec<Message>)>, BoxError> {
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel::<String>();
    let ensure = gateway
        .cluster
        .ensure_pod(plan, &gateway.runtime, move |message| {
            let _ = progress_tx.send(message);
        });
    tokio::pin!(ensure);
    let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
    let mut waiting = Vec::new();
    let pod = loop {
        tokio::select! {
            pod = &mut ensure => break pod,
            Some(message) = progress_rx.recv() => {
                client_tx.send(progress(&message)).await?;
            }
            _ = beat.tick() => {
                client_tx.send(heartbeat()).await?;
            }
            message = client_rx.next() => match message {
                Some(Ok(Message::Close(_))) | None => return Ok(None),
                Some(Ok(message)) => waiting.push(message),
                Some(Err(error)) => return Err(error.into()),
            },
        }
    };
    while let Ok(message) = progress_rx.try_recv() {
        client_tx.send(progress(&message)).await?;
    }
    match pod {
        Ok(pod) => Ok(Some((pod, waiting))),
        Err(error) => {
            client_tx.send(progress(&error.to_string())).await?;
            client_tx.send(Message::Close(None)).await?;
            Err(error.into())
        }
    }
}

async fn connect_relay(pod: &Pod) -> Result<Upstream, BoxError> {
    let endpoint = RelayEndpoint::of(pod).ok_or("the agent pod has no address yet")?;
    connect_relay_at(&endpoint).await
}

pub(crate) async fn connect_relay_at(endpoint: &RelayEndpoint) -> Result<Upstream, BoxError> {
    Ok(connect_relay_url(&endpoint.acp_url(), &endpoint.token).await?)
}

pub(crate) async fn connect_relay_url(
    url: &str,
    token: &str,
) -> Result<Upstream, tungstenite::Error> {
    let mut request = url.into_client_request()?;
    let authorization = format!("Bearer {token}")
        .parse()
        .map_err(|_| tungstenite::Error::Url(tungstenite::error::UrlError::NoHostName))?;
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, authorization);
    let (upstream, _) = tokio_tungstenite::connect_async(request).await?;
    Ok(upstream)
}

/// How often an open connection pings its client. The proxies in front of a
/// gateway (an ingress, an identity-aware proxy) drop a WebSocket that stays
/// quiet past their idle timeout, as one does while the agent thinks or the
/// user reads; a ping well under a minute apart keeps it open.
const KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(20);

/// Pass frames both ways until either side closes, then close the other,
/// pinging the client every [`KEEPALIVE`] meanwhile.
pub(crate) async fn pump<CT, CR, RT, RR>(
    mut client_tx: CT,
    mut client_rx: CR,
    mut relay_tx: RT,
    mut relay_rx: RR,
) -> Result<(), BoxError>
where
    CT: Sink<Message, Error = axum::Error> + Unpin,
    CR: Stream<Item = Result<Message, axum::Error>> + Unpin,
    RT: Sink<tungstenite::Message, Error = tungstenite::Error> + Unpin,
    RR: Stream<Item = Result<tungstenite::Message, tungstenite::Error>> + Unpin,
{
    let mut keepalive =
        tokio::time::interval_at(tokio::time::Instant::now() + KEEPALIVE, KEEPALIVE);
    loop {
        tokio::select! {
            message = client_rx.next() => {
                let Some(message) = message.transpose()? else { break };
                let close = matches!(message, Message::Close(_));
                if let Some(message) = to_relay(message) {
                    relay_tx.send(message).await?;
                }
                if close {
                    break;
                }
            }
            message = relay_rx.next() => {
                let Some(message) = message.transpose()? else { break };
                let close = matches!(message, tungstenite::Message::Close(_));
                if let Some(message) = to_client(message) {
                    client_tx.send(message).await?;
                }
                if close {
                    break;
                }
            }
            _ = keepalive.tick() => {
                client_tx.send(Message::Ping(Default::default())).await?;
            }
        }
    }
    let _ = relay_tx.close().await;
    let _ = client_tx.close().await;
    Ok(())
}

/// Data and close frames cross; pings are answered on each hop.
fn to_relay(message: Message) -> Option<tungstenite::Message> {
    match message {
        Message::Text(text) => Some(tungstenite::Message::text(text.as_str())),
        Message::Binary(bytes) => Some(tungstenite::Message::binary(bytes)),
        Message::Close(_) => Some(tungstenite::Message::Close(None)),
        Message::Ping(_) | Message::Pong(_) => None,
    }
}

fn to_client(message: tungstenite::Message) -> Option<Message> {
    match message {
        tungstenite::Message::Text(text) => Some(Message::Text(text.as_str().into())),
        tungstenite::Message::Binary(bytes) => Some(Message::Binary(bytes)),
        tungstenite::Message::Close(_) => Some(Message::Close(None)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quiet connection pings its client every keepalive, and frames still
    /// cross while it does.
    #[tokio::test(start_paused = true)]
    async fn pings_a_quiet_client_and_still_relays() -> Result<(), BoxError> {
        let (client_tx, mut client_out) = futures::channel::mpsc::unbounded::<Message>();
        let (client_in, client_rx) =
            futures::channel::mpsc::unbounded::<Result<Message, axum::Error>>();
        let (relay_tx, mut relay_out) = futures::channel::mpsc::unbounded::<tungstenite::Message>();
        let (_relay_in, relay_rx) =
            futures::channel::mpsc::unbounded::<Result<tungstenite::Message, tungstenite::Error>>();
        let pump = tokio::spawn(pump(
            client_tx.sink_map_err(axum::Error::new),
            client_rx,
            relay_tx.sink_map_err(|_| tungstenite::Error::ConnectionClosed),
            relay_rx,
        ));

        tokio::time::sleep(KEEPALIVE * 2 + std::time::Duration::from_millis(1)).await;
        for _ in 0..2 {
            assert!(matches!(client_out.next().await, Some(Message::Ping(_))));
        }

        client_in.unbounded_send(Ok(Message::Text("{}".into())))?;
        assert_eq!(
            relay_out.next().await,
            Some(tungstenite::Message::text("{}"))
        );

        client_in.unbounded_send(Ok(Message::Close(None)))?;
        pump.await??;
        assert_eq!(
            relay_out.next().await,
            Some(tungstenite::Message::Close(None))
        );
        Ok(())
    }
}
