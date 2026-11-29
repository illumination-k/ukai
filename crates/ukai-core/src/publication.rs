//! Which of a workspace's reports the session of a pane published
//! ([`ukai_domain::publication`]), so the user finds them under that
//! session rather than among every report the workspace's sessions ever
//! wrote. See "セッションのレポート" in `docs/design.md`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ukai_domain::publication::Published;

use crate::{Layout, PaneContent, ProjectId, ReportSource};

/// Which sessions published each report of a workspace's listing, as the
/// sidebar sorts them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sessions(BTreeMap<PathBuf, Vec<Published>>);

impl Sessions {
    /// What `listing` says about who published its reports.
    pub fn of(listing: &ukai_domain::report::Listing) -> Self {
        Self(
            listing
                .reports
                .iter()
                .filter(|entry| !entry.published.is_empty())
                .map(|entry| (PathBuf::from(&entry.path), entry.published.clone()))
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn published_by(&self, path: &Path, session: &str) -> bool {
        self.0
            .get(path)
            .is_some_and(|published| published.iter().any(|p| p.session == session))
    }

    /// The title the latest publication gave `path`.
    pub fn title(&self, path: &Path) -> Option<&str> {
        self.0.get(path)?.iter().find_map(|p| p.title.as_deref())
    }

    /// `paths` as the reports `session` published and the rest, each in
    /// the order given.
    pub fn split<'a>(
        &self,
        paths: &'a [PathBuf],
        session: &str,
    ) -> (Vec<&'a PathBuf>, Vec<&'a PathBuf>) {
        paths
            .iter()
            .partition(|path| self.published_by(path, session))
    }
}

/// The session of the focused pane, when it is an agent pane of `project`
/// working in `place`: whose reports the sidebar shows first.
pub fn focused_session(
    layout: &Layout,
    project: &ProjectId,
    place: &ReportSource,
) -> Option<String> {
    match layout.content(layout.focused())? {
        PaneContent::Agent {
            project: p,
            agent,
            session: Some(session),
            workspace,
        } if p == project && crate::sidebar::place(agent, workspace.as_ref()) == *place => {
            Some(session.clone())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, sessions: &[(&str, u64)]) -> ukai_domain::report::Entry {
        ukai_domain::report::Entry {
            path: path.into(),
            modified: None,
            published: sessions
                .iter()
                .map(|(session, at)| Published {
                    session: (*session).into(),
                    title: Some(format!("{path} by {session}")),
                    at: *at,
                })
                .collect(),
        }
    }

    #[test]
    fn splits_a_sessions_reports_from_the_rest() {
        let listing = ukai_domain::report::Listing {
            reports: vec![
                entry("reports/c.html", &[("s2", 3)]),
                entry("reports/b.html", &[]),
                entry("reports/a.html", &[("s2", 2), ("s1", 1)]),
            ],
            synced: None,
        };
        let sessions = Sessions::of(&listing);
        let paths: Vec<PathBuf> = listing
            .reports
            .iter()
            .map(|e| PathBuf::from(&e.path))
            .collect();
        let (mine, rest) = sessions.split(&paths, "s1");
        assert_eq!(mine, [&PathBuf::from("reports/a.html")]);
        assert_eq!(
            rest,
            [
                &PathBuf::from("reports/c.html"),
                &PathBuf::from("reports/b.html")
            ]
        );
        let (mine, rest) = sessions.split(&paths, "s2");
        assert_eq!(mine.len(), 2);
        assert_eq!(rest, [&PathBuf::from("reports/b.html")]);
        assert_eq!(
            sessions.title(Path::new("reports/a.html")),
            Some("reports/a.html by s2")
        );
        assert_eq!(sessions.title(Path::new("reports/b.html")), None);
        // A new session has published nothing yet.
        let (mine, rest) = sessions.split(&paths, "s3");
        assert!(mine.is_empty());
        assert_eq!(rest.len(), 3);
    }

    #[test]
    fn the_focused_agent_pane_names_its_workspaces_session() {
        let project = ProjectId("p".into());
        let shared = ukai_acp::PaneWorkspace {
            key: "a1".into(),
            scope: ukai_acp::WorkspaceScope::Shared,
        };
        let mut layout = Layout::default();
        let pane = layout.focused();
        layout.set_content(
            pane,
            PaneContent::Agent {
                project: project.clone(),
                agent: "cloud".into(),
                session: Some("s1".into()),
                workspace: Some(shared.clone()),
            },
        );
        let shared = crate::sidebar::place("cloud", Some(&shared));
        assert_eq!(
            focused_session(&layout, &project, &shared).as_deref(),
            Some("s1")
        );
        assert_eq!(
            focused_session(&layout, &project, &ReportSource::Project),
            None
        );
        assert_eq!(
            focused_session(&layout, &ProjectId("q".into()), &shared),
            None
        );
        layout.set_content(pane, PaneContent::Empty);
        assert_eq!(focused_session(&layout, &project, &shared), None);
    }
}
