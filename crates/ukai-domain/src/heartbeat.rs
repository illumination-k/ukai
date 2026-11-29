//! A heartbeat (see "ハートビート" in `docs/design.md`): a schedule whose
//! prompt goes to its agent's standing session instead of a session of its
//! own, so the agent, a secretary above all, wakes with what it and the
//! user were on. [`standing`] is which session that is, [`marked`] how the
//! prompt reads there, and [`unmarked`] and [`is_quiet`] how the app tells
//! a heartbeat's turn from the user's own.

use crate::secretary::SessionSummary;

/// What an agent answers a heartbeat with when nothing needs the user.
pub const OK: &str = "HEARTBEAT_OK";

/// The start of the line [`marked`] puts first.
const MARK_START: &str = "[ukai] This prompt is a heartbeat of the schedule `";
const MARK_END: &str = "`, not from the user. If nothing needs the user's attention, reply with \
                        only HEARTBEAT_OK.\n\n";

/// `prompt` as the heartbeat of the schedule `name` sends it: marked, so
/// the agent and the user reading the session both see it is not the
/// user's, and saying how to answer when there is nothing to say. A
/// secretary's own mark on the prompt gives way to this one.
pub fn marked(name: &str, prompt: &str) -> String {
    let name = name.trim().replace(['`', '\n', '\r'], " ");
    let prompt = crate::secretary::unmarked(prompt).map_or(prompt, |(_, prompt)| prompt);
    format!("{MARK_START}{name}{MARK_END}{prompt}")
}

/// The schedule's name and the prompt of a text [`marked`] made; `None`
/// for any other text.
pub fn unmarked(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix(MARK_START)?;
    let (name, prompt) = rest.split_once(MARK_END)?;
    (!name.contains('`')).then_some((name, prompt))
}

/// What a prompt asks, without the line a secretary or a heartbeat put
/// before it.
pub fn asked(text: &str) -> &str {
    crate::secretary::unmarked(text)
        .or_else(|| unmarked(text))
        .map_or(text, |(_, prompt)| prompt)
}

/// Whether `reply` is an agent saying a heartbeat found nothing: [`OK`],
/// give or take what surrounds it.
pub fn is_quiet(reply: &str) -> bool {
    reply
        .trim()
        .trim_matches(|c: char| matches!(c, '`' | '*' | '.' | '"'))
        == OK
}

/// The pane key of a schedule's own workspace starts with this; a session
/// there is a run's, never the standing one.
pub const SCHEDULE_KEY_PREFIX: &str = "schedule-";

/// The standing session among `workspaces` (each the sessions its relay
/// lists): the one prompted last, else one only loaded, as `(workspace,
/// session)` indices. `None` when there is no session at all.
pub fn standing<S: AsRef<[SessionSummary]>>(workspaces: &[S]) -> Option<(usize, usize)> {
    workspaces
        .iter()
        .enumerate()
        .flat_map(|(workspace, sessions)| {
            sessions
                .as_ref()
                .iter()
                .enumerate()
                .map(move |(session, summary)| (summary.prompted, workspace, session))
        })
        // The first of equals, so the choice does not move between beats.
        .reduce(|best, next| if next.0 > best.0 { next } else { best })
        .map(|(_, workspace, session)| (workspace, session))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn a_marked_heartbeat_says_whose_it_is_and_how_to_answer() {
        let text = marked("Look `around`", "check the agents");
        assert!(text.contains(OK), "{text}");
        assert_eq!(unmarked(&text), Some(("Look  around ", "check the agents")));
        assert_eq!(asked(&text), "check the agents");
    }

    #[test]
    fn a_secretarys_mark_gives_way_to_the_heartbeats() {
        let text = marked("beat", &crate::secretary::marked("aide", "check"));
        assert_eq!(unmarked(&text), Some(("beat", "check")));
    }

    #[rstest]
    #[case::the_users("check the agents", "check the agents")]
    #[case::a_secretarys(&crate::secretary::marked("aide", "rebase"), "rebase")]
    #[case::quoted_further_in(
        "see: [ukai] This prompt is a heartbeat of the schedule `x`, not from the user.",
        "see: [ukai] This prompt is a heartbeat of the schedule `x`, not from the user."
    )]
    fn other_text_is_not_a_heartbeat(#[case] text: &str, #[case] expected: &str) {
        assert_eq!(unmarked(text), None);
        assert_eq!(asked(text), expected);
    }

    #[rstest]
    #[case::bare("HEARTBEAT_OK", true)]
    #[case::spaced("\n HEARTBEAT_OK\n", true)]
    #[case::as_code("`HEARTBEAT_OK`", true)]
    #[case::with_a_period("HEARTBEAT_OK.", true)]
    #[case::with_news("HEARTBEAT_OK, but the build failed", false)]
    #[case::news("The build failed.", false)]
    #[case::empty("", false)]
    fn tells_a_quiet_reply(#[case] reply: &str, #[case] quiet: bool) {
        assert_eq!(is_quiet(reply), quiet);
    }

    fn session(prompted: Option<i64>) -> SessionSummary {
        SessionSummary {
            prompted,
            ..SessionSummary::default()
        }
    }

    #[rstest]
    #[case::none(vec![], None)]
    #[case::no_sessions(vec![vec![], vec![]], None)]
    #[case::the_last_prompted(
        vec![vec![session(Some(5)), session(Some(9))], vec![session(Some(7))]],
        Some((0, 1))
    )]
    #[case::in_another_workspace(
        vec![vec![session(Some(5))], vec![session(None), session(Some(7))]],
        Some((1, 1))
    )]
    #[case::prompted_over_loaded(vec![vec![session(None), session(Some(1))]], Some((0, 1)))]
    #[case::only_loaded(vec![vec![], vec![session(None), session(None)]], Some((1, 0)))]
    #[case::the_first_of_equals(vec![vec![session(Some(3)), session(Some(3))]], Some((0, 0)))]
    fn picks_the_standing_session(
        #[case] workspaces: Vec<Vec<SessionSummary>>,
        #[case] expected: Option<(usize, usize)>,
    ) {
        assert_eq!(standing(&workspaces), expected);
    }
}
