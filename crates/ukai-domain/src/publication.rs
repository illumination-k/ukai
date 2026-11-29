//! A session publishing a report of a gateway agent's workspace: the agent
//! saying, through the relay's MCP server, that it wrote a report for the
//! user, so the user finds it under that session rather than among every
//! report the workspace's sessions ever wrote. What a valid publication is,
//! so the relay that sends one and `ukai-store` that keeps it agree. See
//! "セッションのレポート" in `docs/design.md`.

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

/// A session publishing a report: the agent saying, through the relay's MCP
/// server, that it wrote or rewrote the report for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    /// The ACP session.
    pub session: String,
    /// What the agent called the report, if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When it was last published, in seconds since the epoch.
    pub at: u64,
}

/// One report a session published, as `ukai-store` lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    pub path: String,
    pub published: Published,
}

/// The wire form of a publication, as `ukai.reports.v1` carries it.
pub mod wire {
    use ukai_proto::reports::v1 as pb;

    use super::{Publication, Published};

    impl From<pb::Publication> for Publication {
        fn from(publication: pb::Publication) -> Self {
            Self {
                path: publication.path,
                published: Published {
                    session: publication.session,
                    title: publication.title,
                    at: u64::try_from(publication.published).unwrap_or(0),
                },
            }
        }
    }

    impl From<Publication> for pb::Publication {
        fn from(publication: Publication) -> Self {
            Self {
                session: publication.published.session,
                path: publication.path,
                title: publication.published.title,
                published: i64::try_from(publication.published.at).unwrap_or(i64::MAX),
            }
        }
    }
}

/// Longest session id. ACP leaves its shape to the agent; agents use UUIDs.
pub const SESSION_MAX: usize = 256;
/// Longest path, in bytes.
pub const PATH_MAX: usize = 1024;
/// Longest title, in characters: one line in the sidebar.
pub const TITLE_MAX: usize = 200;
/// Most publications one workspace keeps: as many as the reports the
/// gateway copies of it.
pub const WORKSPACE_MAX: usize = crate::report::MAX_TREE_FILES;

/// What can be wrong with a publication; [`problems`] lists them all.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    #[error("the publication names no session")]
    EmptySession,
    #[error("a session id is at most {SESSION_MAX} characters, with no control characters")]
    InvalidSession,
    #[error("name the report to publish")]
    EmptyPath,
    #[error(
        "a report's path is relative to the checkout, like `reports/run.html`, at most {PATH_MAX} bytes"
    )]
    InvalidPath,
    #[error("the title is one line of at most {TITLE_MAX} characters")]
    InvalidTitle,
}

/// Everything wrong with `session` publishing `path` as `title`.
pub fn problems(session: &str, path: &str, title: Option<&str>) -> Vec<Problem> {
    let mut problems = Vec::new();
    if session.is_empty() {
        problems.push(Problem::EmptySession);
    } else if session.chars().count() > SESSION_MAX || session.chars().any(char::is_control) {
        problems.push(Problem::InvalidSession);
    }
    if path.is_empty() {
        problems.push(Problem::EmptyPath);
    } else if !is_report_path(path) {
        problems.push(Problem::InvalidPath);
    }
    if let Some(title) = title
        && (title.chars().count() > TITLE_MAX || title.chars().any(char::is_control))
    {
        problems.push(Problem::InvalidTitle);
    }
    problems
}

/// A title as kept: trimmed, and none when that leaves nothing.
pub fn title(title: Option<&str>) -> Option<String> {
    title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
}

/// Whether `path` names a file inside the checkout by plain names alone:
/// relative, with no `.`, `..`, or empty part, and `/` between parts.
fn is_report_path(path: &str) -> bool {
    path.len() <= PATH_MAX
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !part.is_empty())
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::fine("s1", "reports/run.html", Some("Run"), vec![])]
    #[case::untitled("s1", "reports/run.html", None, vec![])]
    #[case::no_session("", "reports/run.html", None, vec![Problem::EmptySession])]
    #[case::long_session(&"s".repeat(SESSION_MAX + 1), "a.html", None, vec![Problem::InvalidSession])]
    #[case::control_in_session("s\n1", "a.html", None, vec![Problem::InvalidSession])]
    #[case::no_path("s1", "", None, vec![Problem::EmptyPath])]
    #[case::absolute("s1", "/etc/passwd", None, vec![Problem::InvalidPath])]
    #[case::parent("s1", "reports/../secret.html", None, vec![Problem::InvalidPath])]
    #[case::current("s1", "./reports/a.html", None, vec![Problem::InvalidPath])]
    #[case::empty_part("s1", "reports//a.html", None, vec![Problem::InvalidPath])]
    #[case::trailing_slash("s1", "reports/", None, vec![Problem::InvalidPath])]
    #[case::backslash("s1", "reports\\a.html", None, vec![Problem::InvalidPath])]
    #[case::long_path("s1", &"a/".repeat(PATH_MAX), None, vec![Problem::InvalidPath])]
    #[case::long_title("s1", "a.html", Some(&*"t".repeat(TITLE_MAX + 1)), vec![Problem::InvalidTitle])]
    #[case::multiline_title("s1", "a.html", Some("a\nb"), vec![Problem::InvalidTitle])]
    #[case::everything("", "../a", Some("a\nb"), vec![Problem::EmptySession, Problem::InvalidPath, Problem::InvalidTitle])]
    fn finds_every_problem(
        #[case] session: &str,
        #[case] path: &str,
        #[case] title: Option<&str>,
        #[case] expected: Vec<Problem>,
    ) {
        assert_eq!(problems(session, path, title), expected);
    }

    #[rstest]
    #[case::kept(Some(" Run "), Some("Run"))]
    #[case::blank(Some("  "), None)]
    #[case::none(None, None)]
    fn keeps_a_trimmed_title(#[case] given: Option<&str>, #[case] kept: Option<&str>) {
        assert_eq!(title(given).as_deref(), kept);
    }
}
