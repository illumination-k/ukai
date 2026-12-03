//! Stopping a workspace: which sessions leave before the pod goes, and how
//! they end.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;

use dioxus::prelude::*;
use rstest::rstest;
use ukai_acp::{PaneWorkspace, SessionEvent, SessionOptions, WorkspaceScope};
use ukai_config::{AgentSpec, Config};
use ukai_core::state::AppState;
use ukai_core::{Direction, Entry, PaneContent, PaneId, ProjectId, Queued, Status};
use ukai_gateway_client::Checkout;

use super::session::{end_left, in_workspace, leave_workspace, stop_question};
use super::{AgentSession, Lease};
use crate::projects::AppSignals;
use crate::voice::DictationOwner;

fn root() -> Element {
    rsx! {}
}

fn spec(agent: &str) -> AgentSpec {
    match agent {
        "local" => AgentSpec::Stdio {
            command: "true".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        },
        agent => AgentSpec::Gateway {
            url: format!("ws://127.0.0.1:9/agents/{agent}/acp"),
            headers: BTreeMap::new(),
            workspace: WorkspaceScope::Shared,
        },
    }
}

/// An app whose panes hold `agents`, each in the workspace beside it and
/// with a session under way.
pub(super) fn app(
    agents: &[(&str, Option<WorkspaceScope>)],
) -> (VirtualDom, AppSignals, Vec<PaneId>) {
    let mut dom = VirtualDom::new(root);
    dom.rebuild_in_place();
    let mut state = AppState::default();
    let project = state.projects.add(Path::new("/nowhere"));
    let config = Config {
        agents: ["cloud", "other", "local"]
            .into_iter()
            .map(|agent| (agent.to_owned(), spec(agent)))
            .collect(),
        ..Config::default()
    };
    let mut panes = vec![state.layout.focused()];
    while panes.len() < agents.len() {
        let Some(pane) = state.layout.split(panes[0], Direction::Horizontal) else {
            panic!("the pane does not split");
        };
        panes.push(pane);
    }
    for (pane, (agent, scope)) in panes.iter().zip(agents) {
        state
            .layout
            .set_content(*pane, content(&project, agent, *pane, *scope));
    }
    let configs = HashMap::from([(project, Ok(config))]);
    let app = dom.in_runtime(|| AppSignals::new(state, configs));
    dom.in_runtime(|| {
        for pane in &panes {
            connected(app, *pane);
        }
    });
    (dom, app, panes)
}

fn content(
    project: &ProjectId,
    agent: &str,
    pane: PaneId,
    scope: Option<WorkspaceScope>,
) -> PaneContent {
    PaneContent::Agent {
        project: project.clone(),
        agent: agent.to_owned(),
        session: None,
        workspace: scope.map(|scope| PaneWorkspace {
            key: format!("pane-{pane}"),
            scope,
        }),
    }
}

/// Give `pane` a session as [`super::connect`] would, without a window: an
/// agent that is not there to answer, which the handle outlives.
fn connected(mut app: AppSignals, pane: PaneId) {
    let Some(PaneContent::Agent {
        agent, workspace, ..
    }) = app.layout.peek().content(pane).cloned()
    else {
        panic!("the pane holds no agent");
    };
    let transport = ukai_acp::resolve(&spec("local"), |_, _| None, None)
        .unwrap_or_else(|error| panic!("{error}"));
    let (handle, _events) = ukai_acp::spawn_session(
        transport,
        SessionOptions {
            cwd: "/nowhere".into(),
            fs_root: None,
            restore: None,
            update_check: None,
            auth: None,
        },
    );
    let checkout = Checkout::resolve(
        &spec(&agent),
        |_, _| None,
        workspace.as_ref(),
        Path::new("/nowhere"),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let lease = Lease::new();
    let composer = lease.composer();
    lease.transcript().write().apply(SessionEvent::TurnRunning);
    app.sessions.write().insert(
        pane,
        AgentSession {
            handle: Some(handle),
            transcript: lease.transcript(),
            composer,
            checkout,
            unread: lease.unread(),
            dictation: Rc::new(DictationOwner(composer.dictation)),
            lease,
        },
    );
}

pub(super) fn session(app: AppSignals, pane: PaneId) -> AgentSession {
    let Some(session) = app.sessions.peek().get(&pane).cloned() else {
        panic!("the pane has no session");
    };
    session
}

fn stopping(app: AppSignals, pane: PaneId) -> bool {
    let session = session(app, pane);
    let transcript = session.transcript.peek();
    session.handle.is_none()
        && matches!(
            transcript.entries.last(),
            Some(Entry::Notice { text, error: false }) if text.contains("Stopping")
        )
}

const SHARED: Option<WorkspaceScope> = Some(WorkspaceScope::Shared);
const POD: Option<WorkspaceScope> = Some(WorkspaceScope::Pod);

/// The panes of one shared workspace leave together; a pane with a pod of
/// its own, another agent's, and a local agent's stay as they are.
#[tokio::test]
async fn every_session_in_the_workspace_leaves_before_its_pod_stops() {
    let (dom, app, panes) = app(&[
        ("cloud", SHARED),
        ("cloud", SHARED),
        ("cloud", POD),
        ("other", SHARED),
        ("local", None),
    ]);
    dom.in_runtime(|| {
        let left = leave_workspace(app, panes[0]);
        assert_eq!(left.len(), 2);
        assert!(stopping(app, panes[0]) && stopping(app, panes[1]));
        for pane in &panes[2..] {
            let session = session(app, *pane);
            assert!(session.handle.is_some(), "pane {pane} left");
            assert!(session.transcript.peek().entries.is_empty());
        }

        end_left(&left, None);
        for pane in &panes[..2] {
            let status = session(app, *pane).transcript.peek().status.clone();
            assert_eq!(status, Status::Closed { error: None });
        }
        assert_eq!(
            session(app, panes[2]).transcript.peek().status,
            Status::Busy
        );
    });
}

#[tokio::test]
async fn a_pod_of_one_pane_stops_without_the_others() {
    let (dom, app, panes) = app(&[("cloud", POD), ("cloud", POD), ("cloud", SHARED)]);
    dom.in_runtime(|| {
        assert_eq!(in_workspace(app, panes[0]), vec![panes[0]]);
        assert_eq!(leave_workspace(app, panes[0]).len(), 1);
        assert!(session(app, panes[1]).handle.is_some());
        assert!(session(app, panes[2]).handle.is_some());
    });
}

/// A pane that is not connected, or whose session has ended, still names
/// the workspace, and has nothing of its own to leave.
#[tokio::test]
async fn a_pane_without_a_session_stops_the_workspace_of_the_others() {
    let (dom, app, panes) = app(&[("cloud", SHARED), ("cloud", SHARED), ("cloud", SHARED)]);
    dom.in_runtime(|| {
        let mut sessions = app.sessions;
        sessions.write().remove(&panes[0]);
        let mut ended = session(app, panes[1]).transcript;
        ended.write().apply(SessionEvent::Closed { error: None });

        assert_eq!(in_workspace(app, panes[0]), vec![panes[2]]);
        let left = leave_workspace(app, panes[0]);
        assert_eq!(left.len(), 1);
        assert!(stopping(app, panes[2]));
        assert!(session(app, panes[1]).handle.is_some());
    });
}

/// A stop that failed reads as a disconnection, and what waited for the
/// turn goes back to the composer either way.
#[tokio::test]
async fn a_failed_stop_disconnects_and_hands_back_the_queued_message() {
    let (dom, app, panes) = app(&[("cloud", POD)]);
    dom.in_runtime(|| {
        let AgentSession {
            mut transcript,
            composer,
            ..
        } = session(app, panes[0]);
        transcript.write().queue(Queued {
            text: "and then this".to_owned(),
            attachments: Vec::new(),
        });
        let left = leave_workspace(app, panes[0]);
        end_left(&left, Some("could not stop the workspace: down".to_owned()));
        let transcript = transcript.peek();
        assert_eq!(
            transcript.status,
            Status::Closed {
                error: Some("could not stop the workspace: down".to_owned())
            }
        );
        assert!(transcript.queued.is_none());
        assert_eq!(*composer.draft.peek(), "and then this");
    });
}

#[rstest]
#[case::alone(0, "the session in it ends")]
#[case::one_other(1, "another pane's too")]
#[case::more(3, "those of 3 other panes too")]
fn the_question_says_whose_sessions_end(#[case] others: usize, #[case] says: &str) {
    let question = stop_question(others);
    assert!(question.contains(says), "{question}");
    assert!(question.contains("working tree is kept"), "{question}");
}
