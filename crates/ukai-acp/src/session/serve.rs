//! A connected session's command loop: prompts, steers, settings, and the
//! answers to parked permission requests.

use std::collections::HashMap;
use std::path::PathBuf;

use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, ListSessionsRequest, PromptRequest, RequestPermissionOutcome,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigOptionValue, SessionId,
    SetSessionConfigOptionRequest,
};
use agent_client_protocol::{Agent, ConnectionTo, Responder, UntypedMessage};
use tokio::sync::mpsc;

use super::translate::{config_options, serde_label};
use super::{
    ConfigInput, Ended, Events, Link, Parked, PastSession, PermissionId, STEER_METHOD,
    SessionCommand, SessionEvent, TokenUsage,
};

/// Pass commands to the agent until the connection or the handle goes.
pub(super) async fn serve(
    cx: &ConnectionTo<Agent>,
    session_id: &SessionId,
    link: &mut Link,
    events: &Events,
    commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
    mut park_rx: mpsc::UnboundedReceiver<Parked>,
) -> Result<Ended, agent_client_protocol::Error> {
    let mut parked: HashMap<PermissionId, Responder<RequestPermissionResponse>> = HashMap::new();
    // Steers that reached the agent after their turn ended, to send as turns.
    let (late_tx, mut late_rx) = mpsc::unbounded_channel::<Vec<ContentBlock>>();
    loop {
        // What arrived while no connection was up goes first.
        let command = match link.pending.pop_front() {
            Some(command) => Some(command),
            None => tokio::select! {
                Some(blocks) = late_rx.recv() => {
                    let _ = events.send(SessionEvent::TurnRunning);
                    send_prompt(cx, session_id, blocks, events)?;
                    continue;
                }
                Some((id, responder)) = park_rx.recv() => {
                    parked.insert(id, responder);
                    continue;
                }
                command = commands.recv() => command,
                () = cx.incoming_closed() => return Ok(Ended::Lost),
            },
        };
        // A permission request parked an instant ago must be
        // visible to the command that answers it.
        while let Ok((id, responder)) = park_rx.try_recv() {
            parked.insert(id, responder);
        }
        match command {
            None => return Ok(Ended::Handle),
            Some(SessionCommand::Prompt(prompt)) => {
                send_prompt(cx, session_id, prompt.into_blocks(), events)?;
            }
            Some(SessionCommand::Steer(prompt)) => {
                steer(
                    cx,
                    session_id,
                    prompt.into_blocks(),
                    events,
                    late_tx.clone(),
                )?;
            }
            Some(SessionCommand::Cancel) => {
                cx.send_notification(CancelNotification::new(session_id.clone()))?;
                for (_, responder) in parked.drain() {
                    responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    ))?;
                }
            }
            Some(SessionCommand::SetConfig { id, value }) => {
                set_config(cx, session_id, id, value, events)?;
            }
            Some(SessionCommand::ListSessions) => {
                let events = events.clone();
                let request = list_sessions(cx.clone(), link.cwd.clone());
                cx.spawn(async move {
                    let event = match request.await {
                        Ok(sessions) => SessionEvent::Sessions { sessions },
                        Err(error) => SessionEvent::SessionsFailed {
                            message: error.to_string(),
                        },
                    };
                    let _ = events.send(event);
                    Ok(())
                })?;
            }
            // Only setup waits on these.
            Some(SessionCommand::Proceed | SessionCommand::Authenticate { .. }) => {}
            Some(SessionCommand::ResolvePermission { id, option }) => {
                if let Some(responder) = parked.remove(&id) {
                    let outcome = match option {
                        Some(option) => RequestPermissionOutcome::Selected(
                            SelectedPermissionOutcome::new(option),
                        ),
                        None => RequestPermissionOutcome::Cancelled,
                    };
                    responder.respond(RequestPermissionResponse::new(outcome))?;
                }
            }
        }
    }
}

/// Send `blocks` into the running turn. When the turn ended before they
/// reached the agent, they come back on `late` to be sent as a turn.
fn steer(
    cx: &ConnectionTo<Agent>,
    session_id: &SessionId,
    blocks: Vec<ContentBlock>,
    events: &Events,
    late: mpsc::UnboundedSender<Vec<ContentBlock>>,
) -> Result<(), agent_client_protocol::Error> {
    let params = serde_json::json!({
        "sessionId": session_id,
        "prompt": blocks,
        // Hand the message back rather than have the
        // agent start a turn this client would not see end.
        "_meta": { "steering": { "idleBehavior": "promptRequired" } },
    });
    let events = events.clone();
    cx.send_request(UntypedMessage::new(STEER_METHOD, params)?)
        .on_receiving_result(async move |result| {
            match result {
                Ok(response)
                    if response
                        .get("outcome")
                        .is_some_and(|o| *o == "promptRequired") =>
                {
                    let _ = late.send(blocks);
                }
                Ok(_) => {}
                // Recorded or not, the reconnect's replay shows it.
                Err(error) if agent_client_protocol::is_incoming_transport_closed(&error) => {}
                Err(error) => {
                    let _ = events.send(SessionEvent::SteerFailed {
                        message: error.to_string(),
                    });
                }
            }
            Ok(())
        })
}

/// Change one of the session's settings, reporting the settings it leaves.
fn set_config(
    cx: &ConnectionTo<Agent>,
    session_id: &SessionId,
    id: String,
    value: ConfigInput,
    events: &Events,
) -> Result<(), agent_client_protocol::Error> {
    let events = events.clone();
    let value = match value {
        ConfigInput::Select(value) => SessionConfigOptionValue::value_id(value),
        ConfigInput::Toggle(on) => SessionConfigOptionValue::boolean(on),
    };
    cx.send_request(SetSessionConfigOptionRequest::new(
        session_id.clone(),
        id,
        value,
    ))
    .on_receiving_result(async move |result| {
        let event = match result {
            Ok(response) => SessionEvent::ConfigChanged {
                options: config_options(response.config_options),
            },
            // The reconnect's `Ready` carries the settings as they are.
            Err(error) if agent_client_protocol::is_incoming_transport_closed(&error) => {
                return Ok(());
            }
            Err(error) => SessionEvent::ConfigFailed {
                message: error.to_string(),
            },
        };
        let _ = events.send(event);
        Ok(())
    })
}

/// Pages of `session/list` to follow before giving up on the rest.
const MAX_SESSION_PAGES: usize = 10;

/// Every session the agent keeps for `cwd`, following `nextCursor`.
async fn list_sessions(
    cx: ConnectionTo<Agent>,
    cwd: PathBuf,
) -> Result<Vec<PastSession>, agent_client_protocol::Error> {
    let mut sessions = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_SESSION_PAGES {
        let page = cx
            .send_request(ListSessionsRequest::new().cwd(cwd.clone()).cursor(cursor))
            .block_task()
            .await?;
        sessions.extend(page.sessions.into_iter().map(|info| PastSession {
            id: info.session_id.0.to_string(),
            title: info.title,
            updated_at: info.updated_at,
        }));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok(sessions)
}

/// Start a turn. The request is prepared so the turn-end event is ordered
/// after every update the agent sent before its response.
fn send_prompt(
    cx: &ConnectionTo<Agent>,
    session_id: &SessionId,
    blocks: Vec<ContentBlock>,
    events: &Events,
) -> Result<(), agent_client_protocol::Error> {
    let events = events.clone();
    events.turn_started();
    let _ = events.send(SessionEvent::TurnStarted);
    cx.prepare_request(PromptRequest::new(session_id.clone(), blocks))
        .on_receiving_result(async move |result| {
            let event = match result {
                Ok(response) => SessionEvent::TurnEnded {
                    stop_reason: serde_label(&response.stop_reason),
                    tokens: response.usage.map(TokenUsage::from),
                },
                // The connection dropped, not the turn: a new connection
                // hears how it goes.
                Err(error) if agent_client_protocol::is_incoming_transport_closed(&error) => {
                    return Ok(());
                }
                Err(error) => SessionEvent::PromptFailed {
                    message: error.to_string(),
                },
            };
            let _ = events.send(event);
            // An error here would end the connection.
            Ok(())
        })
}
