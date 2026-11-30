//! Reading a pane's session again from its agent: when it can be, and what
//! is kept of the pane.

use dioxus::prelude::*;
use rstest::rstest;
use ukai_core::{Queued, Status};

use super::session::{can_refresh, refresh, refreshable};
use super::stop_tests::{app, session};

/// A session with an id can be read again, but for a local agent's during a
/// turn, which would end with its process.
#[rstest]
#[case::local_between_turns("local", true, Status::Idle, true)]
#[case::local_in_a_turn("local", true, Status::Busy, false)]
#[case::remote_between_turns("cloud", true, Status::Idle, true)]
#[case::remote_in_a_turn("cloud", true, Status::Busy, true)]
#[case::ended("cloud", true, Status::Closed { error: None }, true)]
#[case::not_yet_a_session("cloud", false, Status::Connecting, false)]
#[tokio::test]
async fn a_session_is_read_again_unless_that_ends_its_turn(
    #[case] agent: &str,
    #[case] started: bool,
    #[case] status: Status,
    #[case] expected: bool,
) {
    let (dom, app, panes) = app(&[(agent, None)]);
    dom.in_runtime(|| {
        let mut transcript = session(app, panes[0]).transcript;
        {
            let mut transcript = transcript.write();
            transcript.session_id = started.then(|| "s1".to_owned());
            transcript.status = status.clone();
        }
        assert_eq!(can_refresh(app, panes[0]), expected);
        assert_eq!(
            refreshable(app.sessions, panes[0]),
            started.then_some(status == Status::Busy)
        );
    });
}

/// A pane without a session has nothing to read again.
#[tokio::test]
async fn a_pane_without_a_session_is_not_read_again() {
    let (dom, app, panes) = app(&[("cloud", None)]);
    dom.in_runtime(|| {
        let mut sessions = app.sessions;
        sessions.write().remove(&panes[0]);
        assert!(!can_refresh(app, panes[0]));
        assert_eq!(refreshable(app.sessions, panes[0]), None);
        refresh(app, panes[0]);
        assert!(app.sessions.peek().is_empty());
    });
}

/// Reading again replaces the transcript and keeps the composer, with the
/// message that waited for the turn back in it. The agent is not declared,
/// so connecting needs no window.
#[tokio::test]
async fn reading_again_replaces_the_transcript_and_hands_back_the_queued_message() {
    let (dom, app, panes) = app(&[("undeclared", None)]);
    dom.in_runtime(|| {
        let before = session(app, panes[0]);
        let mut transcript = before.transcript;
        transcript.write().session_id = Some("s1".to_owned());
        transcript.write().queue(Queued {
            text: "and then this".to_owned(),
            attachments: Vec::new(),
        });

        refresh(app, panes[0]);
        let after = session(app, panes[0]);
        assert!(after.transcript != transcript);
        assert!(after.composer == before.composer);
        assert_eq!(*after.composer.draft.peek(), "and then this");
    });
}

/// A local agent's turn is left as it is.
#[tokio::test]
async fn a_local_agents_turn_is_not_left() {
    let (dom, app, panes) = app(&[("local", None)]);
    dom.in_runtime(|| {
        let mut transcript = session(app, panes[0]).transcript;
        transcript.write().session_id = Some("s1".to_owned());

        refresh(app, panes[0]);
        let after = session(app, panes[0]);
        assert!(after.transcript == transcript && after.handle.is_some());
        assert_eq!(transcript.peek().status, Status::Busy);
    });
}
