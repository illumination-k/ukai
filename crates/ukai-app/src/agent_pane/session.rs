//! Starting, restarting, and continuing a pane's session.

use std::rc::Rc;

use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use ukai_acp::{
    FsRoot, PaneWorkspace, PermissionId, SessionEvent, SessionEvents, SessionHandle,
    SessionOptions, UpdateCheck,
};
use ukai_core::config::ApplyDefaults;
use ukai_core::permission::{self, Answer, Asked};
use ukai_core::{Alert, Entry, PaneContent, PaneId, ProjectId, Status, Transcript};
use ukai_gateway_client::{Checkout, RestartEndpoint};

use super::{AgentSession, Composer, Lease, Sessions, branch};
use crate::alert;
use crate::projects::{AppSignals, ProjectContext, is_local_agent, project_context};
use crate::voice::DictationOwner;

/// Start a session for the agent `pane` holds. With `resume`, continue the
/// ACP session recorded for the pane (if any) instead of starting a new one.
pub fn connect(app: AppSignals, pane: PaneId, resume: bool) {
    connect_expecting(app, pane, resume, None);
}

/// [`connect`] after restarting the agent to reach release `expecting`.
fn connect_expecting(app: AppSignals, pane: PaneId, resume: bool, expecting: Option<String>) {
    let AppSignals {
        projects,
        configs,
        mut layout,
        mut sessions,
        ..
    } = app;
    let Some(PaneContent::Agent {
        project,
        agent,
        session,
        workspace,
    }) = layout.peek().content(pane).cloned()
    else {
        return;
    };
    // A reconnect keeps the pane's composer and starts a transcript.
    let (lease, dictation) = sessions.peek().get(&pane).map_or_else(
        || {
            let lease = Lease::new();
            let owner = Rc::new(DictationOwner(lease.composer().dictation));
            (lease, owner)
        },
        |session| (session.lease.reconnected(), session.dictation.clone()),
    );
    let mut transcript = lease.transcript();
    let composer = lease.composer();
    let unread = lease.unread();
    let restore = if resume { session } else { None };
    let source = match projects.peek().get(&project) {
        Some(project) => format!("{agent} · {}", project.name()),
        None => agent.clone(),
    };
    let mut defaults = ApplyDefaults::new(projects.peek().defaults(&project, &agent));
    let context = project_context(&projects.peek(), &configs.peek(), &project);
    let checkout = context
        .as_ref()
        .ok()
        .and_then(|context| checkout_of(context, &agent, workspace.as_ref()));
    let started = context.and_then(|context| {
        start_session(&context, &agent, workspace.as_ref(), restore, expecting)
    });
    let handle = match started {
        Ok((handle, mut events)) => {
            let window = dioxus::desktop::window();
            // The events end once the pane's entry drops the handle, so
            // this holds none: only the lease, for the events still to come.
            lease.spawn(async move {
                while let Some(event) = events.recv().await {
                    // The app left this session itself, to restart its
                    // agent, and the transcript says so already.
                    if matches!(event, SessionEvent::Closed { error: None })
                        && left(sessions, pane, transcript)
                    {
                        break;
                    }
                    if let SessionEvent::Ready { session_id, .. } = &event {
                        layout.write().record_session(pane, session_id.clone());
                    }
                    if let Some((id, value)) = defaults.on_event(&event)
                        && let Some(handle) = handle_of(sessions, pane, transcript)
                    {
                        handle.set_config(id, value);
                    }
                    let ended = matches!(event, SessionEvent::TurnEnded { .. });
                    // A rule answers the request in the user's place, so
                    // it raises nothing.
                    let ruled = ruled(app, &project, &agent, &transcript.peek(), &event);
                    let raised = Alert::of(&event, &transcript.peek()).filter(|_| ruled.is_none());
                    transcript.write().apply(event);
                    if let Some((id, answer)) = ruled
                        && let Some(handle) = handle_of(sessions, pane, transcript)
                        && handle.resolve_permission(id, Some(answer.option.id.clone()))
                    {
                        transcript.write().answer_permission_by(id, &answer);
                    }
                    if transcript.peek().queued.is_some() {
                        follow_queued(sessions, pane, transcript, composer);
                    }
                    if let Some(raised) = raised {
                        alert::raise(&window, layout, pane, unread, &source, &raised);
                    }
                    if ended {
                        branch::record(app, pane);
                    }
                }
            });
            Some(handle)
        }
        Err(error) => {
            transcript
                .write()
                .apply(SessionEvent::Closed { error: Some(error) });
            None
        }
    };
    // Replacing an entry drops the previous handle, which ends that session.
    sessions.write().insert(
        pane,
        AgentSession {
            handle,
            transcript,
            composer,
            checkout,
            unread,
            dictation,
            lease,
        },
    );
}

/// Whether `pane` holds a session its agent can be asked for again
/// ([`refresh`]), and whether a turn runs in it; `None` before the session
/// has an id, as while it connects.
pub fn refreshable(sessions: Sessions, pane: PaneId) -> Option<bool> {
    let session = sessions.read().get(&pane).cloned()?;
    let transcript = session.transcript.read();
    transcript.session_id.as_ref()?;
    Some(transcript.status == Status::Busy)
}

/// Read `pane`'s session again from its agent: leave the connection and
/// load the same session over a new one, so the transcript, the status,
/// and what runs in the background are what the agent has now, whatever
/// the pane came to show. A message waiting for the turn goes back to the
/// composer.
///
/// Nothing during a turn of an agent on this machine: its process ends with
/// the connection, and the turn with it. A remote agent's turn goes on
/// without the client, which is told of it when it comes back.
pub fn refresh(app: AppSignals, pane: PaneId) {
    if !can_refresh(app, pane) {
        return;
    }
    if let Some(session) = app.sessions.peek().get(&pane).cloned() {
        let mut transcript = session.transcript;
        // Whatever the turn's state: this transcript sees no end of it.
        let queued = transcript.write().queued.take();
        if let Some(steer) = queued {
            session.composer.restore(steer);
        }
    }
    connect(app, pane, true);
}

/// Whether [`refresh`] does anything for `pane` as it stands.
pub fn can_refresh(app: AppSignals, pane: PaneId) -> bool {
    let Some(session) = app.sessions.peek().get(&pane).cloned() else {
        return false;
    };
    let transcript = session.transcript.peek();
    transcript.session_id.is_some() && !(transcript.status == Status::Busy && is_local(app, pane))
}

/// Whether `pane`'s agent is a process of this machine.
fn is_local(app: AppSignals, pane: PaneId) -> bool {
    matches!(
        app.layout.peek().content(pane),
        Some(PaneContent::Agent { project, agent, .. })
            if is_local_agent(&app.configs.peek(), project, agent)
    )
}

/// The answer the project's rules give to `event`, when it is a permission
/// request they cover: the configuration's `[[permissions]]`, then what the
/// user chose to always allow. Read anew for each request, so a rule saved
/// or forgotten a moment ago counts.
fn ruled(
    app: AppSignals,
    project: &ProjectId,
    agent: &str,
    transcript: &Transcript,
    event: &SessionEvent,
) -> Option<(PermissionId, Answer)> {
    let SessionEvent::PermissionRequested {
        id,
        tool_call,
        title,
        kind,
        options,
    } = event
    else {
        return None;
    };
    let configs = app.configs.peek();
    let rules = match configs.get(project) {
        Some(Ok(config)) => config.permissions.as_slice(),
        _ => &[],
    };
    let asked = Asked {
        agent,
        kind: kind.as_deref().or_else(|| transcript.tool_kind(tool_call)),
        title,
    };
    let projects = app.projects.peek();
    permission::decide(rules, projects.permissions(project), asked, options)
        .map(|answer| (*id, answer))
}

/// Whether `pane` still shows `transcript` but has dropped its handle.
fn left(sessions: Sessions, pane: PaneId, transcript: Signal<Transcript>) -> bool {
    sessions
        .peek()
        .get(&pane)
        .is_some_and(|session| session.transcript == transcript && session.handle.is_none())
}

/// The handle of the session showing in `transcript`, while it is still
/// `pane`'s: a reconnect replaces the pane's session, and closing ends it.
fn handle_of(
    sessions: Sessions,
    pane: PaneId,
    transcript: Signal<Transcript>,
) -> Option<SessionHandle> {
    sessions
        .peek()
        .get(&pane)
        .filter(|session| session.transcript == transcript)
        .and_then(|session| session.handle.clone())
}

/// Where `pane`'s agent works: what its session found, else resolved anew.
pub(super) fn checkout_for(app: AppSignals, pane: PaneId) -> Option<Checkout> {
    if let Some(session) = app.sessions.peek().get(&pane) {
        return session.checkout.clone();
    }
    let Some(PaneContent::Agent {
        project,
        agent,
        workspace,
        ..
    }) = app.layout.peek().content(pane).cloned()
    else {
        return None;
    };
    let context = project_context(&app.projects.peek(), &app.configs.peek(), &project).ok()?;
    checkout_of(&context, &agent, workspace.as_ref())
}

/// Where the pane's agent works: the project root, or its gateway workspace.
fn checkout_of(
    context: &ProjectContext,
    agent: &str,
    workspace: Option<&PaneWorkspace>,
) -> Option<Checkout> {
    let spec = context.config.agent(agent)?;
    Checkout::resolve(&spec, ukai_acp::system_lookup, workspace, &context.root)
        .inspect_err(|error| tracing::warn!(%error, "cannot reach the agent's checkout"))
        .ok()
        .flatten()
}

fn start_session(
    context: &ProjectContext,
    agent: &str,
    workspace: Option<&PaneWorkspace>,
    restore: Option<String>,
    expecting: Option<String>,
) -> Result<(SessionHandle, SessionEvents), String> {
    let spec = context
        .config
        .agent(agent)
        .ok_or_else(|| format!("agent `{agent}` is not declared for this project"))?;
    let transport =
        ukai_acp::resolve(&spec, ukai_acp::system_lookup, workspace).map_err(|e| e.to_string())?;
    let fs_root = FsRoot::new(&context.root).map_err(|e| e.to_string())?;
    Ok(ukai_acp::spawn_session(
        transport,
        SessionOptions {
            cwd: context.root.clone(),
            fs_root: Some(fs_root),
            restore,
            update_check: Some(match expecting {
                Some(latest) => UpdateCheck::npm().expecting(latest),
                None => UpdateCheck::npm(),
            }),
            auth: context.config.auth.get(agent).cloned(),
        },
    ))
}

/// Restart `pane`'s agent so that it comes back at release `latest`, then
/// start a new session on it: a gateway agent's workspace pod is replaced,
/// and a local agent's process is started again.
pub(super) fn restart_to_update(app: AppSignals, pane: PaneId, latest: String) {
    let endpoint = restart_endpoint(app, pane);
    let lease = app.sessions.peek().get(&pane).map(|s| s.lease.clone());
    let transcript = lease.as_ref().map(Lease::transcript);
    let report = move |event: SessionEvent| {
        if let Some(mut transcript) = transcript {
            transcript.write().apply(event);
        }
    };
    match endpoint {
        Ok(None) => connect_expecting(app, pane, false, Some(latest)),
        Ok(Some(endpoint)) => {
            if let Some(mut transcript) = transcript {
                transcript.write().skip_update();
            }
            // Leave the pod before it goes, rather than be cut off by it.
            let mut sessions = app.sessions;
            if let Some(session) = sessions.write().get_mut(&pane) {
                session.handle = None;
            }
            report(SessionEvent::Preparing {
                message: "Restarting the agent's workspace".to_owned(),
            });
            let restart = async move {
                match endpoint.restart().await {
                    Ok(()) => connect_expecting(app, pane, false, Some(latest)),
                    Err(error) => report(SessionEvent::Closed {
                        error: Some(format!("could not restart the agent: {error}")),
                    }),
                }
            };
            match lease {
                Some(lease) => lease.spawn(restart),
                None => {
                    spawn_forever(restart);
                }
            }
        }
        Err(error) => report(SessionEvent::Closed {
            error: Some(format!("could not restart the agent: {error}")),
        }),
    }
}

/// Where `pane`'s agent is restarted: `None` for an agent that is no
/// gateway's, which has no pod to stop.
fn restart_endpoint(app: AppSignals, pane: PaneId) -> Result<Option<RestartEndpoint>, String> {
    let Some(PaneContent::Agent {
        project,
        agent,
        workspace,
        ..
    }) = app.layout.peek().content(pane).cloned()
    else {
        return Ok(None);
    };
    let context = project_context(&app.projects.peek(), &app.configs.peek(), &project)?;
    let spec = context
        .config
        .agent(&agent)
        .ok_or_else(|| format!("agent `{agent}` is not declared for this project"))?;
    RestartEndpoint::resolve(&spec, ukai_acp::system_lookup, workspace.as_ref())
        .map_err(|e| e.to_string())
}

const STOP: &str = "Stop";

/// Stop the pod `pane`'s gateway agent works in, once the user agrees:
/// every session in that workspace ends, also those of other panes, and the
/// next connection starts a new pod. Nothing for an agent that is no
/// gateway's.
///
/// Asking is a native dialog, and so is failing when no transcript is there
/// to say it: a pane that has not connected can stop its pod too.
pub fn stop_workspace(app: AppSignals, pane: PaneId) {
    let endpoint = match restart_endpoint(app, pane) {
        Ok(Some(endpoint)) => Ok(endpoint),
        Ok(None) => return,
        Err(error) => Err(error),
    };
    spawn_forever(async move {
        let endpoint = match endpoint {
            Ok(endpoint) => endpoint,
            Err(error) => return cannot_stop(error).await,
        };
        let others = in_workspace(app, pane)
            .into_iter()
            .filter(|other| *other != pane)
            .count();
        let confirmed = rfd::AsyncMessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Stop this workspace?")
            .set_description(stop_question(others))
            .set_buttons(rfd::MessageButtons::OkCancelCustom(
                STOP.to_owned(),
                "Cancel".to_owned(),
            ))
            .show()
            .await;
        let confirmed = match confirmed {
            rfd::MessageDialogResult::Ok | rfd::MessageDialogResult::Yes => true,
            rfd::MessageDialogResult::Custom(button) => button == STOP,
            rfd::MessageDialogResult::No | rfd::MessageDialogResult::Cancel => false,
        };
        if !confirmed {
            return;
        }
        let left = leave_workspace(app, pane);
        let error = endpoint
            .restart()
            .await
            .err()
            .map(|error| format!("could not stop the workspace: {error}"));
        match error {
            Some(error) if left.is_empty() => cannot_stop(error).await,
            error => end_left(&left, error),
        }
    });
}

/// What stopping a workspace does, for the user to agree to; `others` is
/// how many sessions of other panes run in it.
pub(super) fn stop_question(others: usize) -> String {
    let ends = match others {
        0 => "the session in it ends".to_owned(),
        1 => "the sessions in it end, another pane's too".to_owned(),
        others => format!("the sessions in it end, those of {others} other panes too"),
    };
    format!(
        "Its pod stops and {ends}. The working tree is kept as when the pod stops idle, and \
         the next connection starts a new pod."
    )
}

async fn cannot_stop(error: String) {
    rfd::AsyncMessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Could not stop the workspace")
        .set_description(error)
        .show()
        .await;
}

/// The panes with a session under way where `pane`'s agent works, `pane`
/// among them if it has one.
pub(super) fn in_workspace(app: AppSignals, pane: PaneId) -> Vec<PaneId> {
    let checkout = checkout_for(app, pane);
    let sessions = app.sessions.peek();
    let mut panes: Vec<PaneId> = sessions
        .iter()
        .filter(|(other, session)| {
            let shares = **other == pane
                || matches!(
                    (&checkout, &session.checkout),
                    (Some(one), Some(other)) if one.same_as(other)
                );
            shares
                && session.handle.is_some()
                && !matches!(session.transcript.peek().status, Status::Closed { .. })
        })
        .map(|(other, _)| *other)
        .collect();
    panes.sort_unstable();
    panes
}

/// Leave the sessions where `pane`'s agent works ([`in_workspace`]) before
/// their pod goes: a session cut off by it would reconnect, and start the
/// pod again. Their transcripts are kept (the leases) to say how it ended.
pub(super) fn leave_workspace(app: AppSignals, pane: PaneId) -> Vec<Lease> {
    let panes = in_workspace(app, pane);
    if panes.is_empty() {
        return Vec::new();
    }
    let mut sessions = app.sessions;
    let mut sessions = sessions.write();
    let mut left = Vec::new();
    for pane in panes {
        let Some(session) = sessions.get_mut(&pane) else {
            continue;
        };
        session.handle = None;
        session.transcript.write().entries.push(Entry::Notice {
            text: "Stopping the agent's workspace".to_owned(),
            error: false,
        });
        left.push(session.lease.clone());
    }
    left
}

/// End the sessions [`leave_workspace`] left: closed, or disconnected by
/// `error` when the pod could not be stopped. A message waiting for the
/// turn goes back to its composer.
pub(super) fn end_left(left: &[Lease], error: Option<String>) {
    for lease in left {
        let mut transcript = lease.transcript();
        transcript.write().apply(SessionEvent::Closed {
            error: error.clone(),
        });
        let queued = transcript.write().take_queued();
        if let Some(steer) = queued {
            lease.composer().restore(steer);
        }
    }
}

/// Send the message queued behind a turn that has stopped, or hand it back to
/// the composer when the session cannot take it.
fn follow_queued(
    sessions: Sessions,
    pane: PaneId,
    mut transcript: Signal<Transcript>,
    composer: Composer,
) {
    let Some(steer) = transcript.write().take_queued() else {
        return;
    };
    // A reconnect replaces the pane's session; this transcript's handle is gone then.
    let handle = handle_of(sessions, pane, transcript);
    let idle = transcript.peek().status == Status::Idle;
    if idle && handle.is_some_and(|handle| handle.prompt(steer.prompt())) {
        let sent = steer.shown();
        transcript.write().push_prompt(steer.text, sent);
    } else {
        composer.restore(steer);
    }
}
