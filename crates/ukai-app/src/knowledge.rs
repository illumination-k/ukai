//! Knowledge: notes a gateway keeps outside the repositories its agents
//! work on, per scope (a project `gateway.toml` names, else a repository).
//! The app lists every project's in the sidebar, the gateway agents sharing
//! a scope together, and shows one in a note pane, to read or edit;
//! the agents read and write the same notes through the relay's MCP server,
//! so a note can change under the pane, which then shows the new one. Notes
//! open in the note pane already there, so one pane follows the sidebar.

use std::collections::HashMap;
use std::time::Duration;

use dioxus::prelude::*;
use ukai_acp::knowledge::{KnowledgeEndpoint, KnowledgeError};
use ukai_config::AgentSpec;
use ukai_core::{PaneContent, ProjectId};
use ukai_domain::knowledge::{self, Editor, Listing, NoteSummary};

use crate::follow::Workspace;
use crate::layout::launch_target;
use crate::projects::AppSignals;

mod pane;
mod sidebar;

pub use pane::NoteView;
pub use sidebar::{FollowKnowledge, KnowledgeNode};

/// How often the app asks the gateways for their notes.
const LIST_EVERY: Duration = Duration::from_secs(15);
/// How often an open note pane asks for its note.
const PANE_EVERY: Duration = Duration::from_secs(5);

/// `error` as the user reads it, one problem per line.
fn explain(error: &KnowledgeError) -> Vec<String> {
    match error {
        KnowledgeError::Refused(problems) => problems.clone(),
        KnowledgeError::NotFound => {
            vec!["The gateway does not know this note or agent.".to_owned()]
        }
        other => vec![other.to_string()],
    }
}

/// Ask the note listings and open note panes to read again.
fn refresh(app: AppSignals) {
    let mut revision = app.knowledge_revision;
    *revision.write() += 1;
}

/// Show a note (or a new one, with `note` `None`): focus the pane that
/// already shows it, else replace the note in the nearest pane showing one,
/// else open it where [`launch_target`] puts it. A pane with a draft, a new
/// note or an edit not saved yet, is left alone, so the draft is not lost.
pub fn open_note(app: AppSignals, project: &ProjectId, agent: &str, note: Option<String>) {
    let mut layout = app.layout;
    let shown = note.as_ref().and_then(|name| {
        layout.peek().contents().find_map(|(pane, content)| {
            matches!(content, PaneContent::Note { agent: a, note: Some(n), .. } if a == agent && n == name)
                .then_some(pane)
        })
    });
    if let Some(pane) = shown {
        layout.write().focus(pane);
        return;
    }
    let editing = app.editing_notes.peek();
    let reused = layout.peek().nearest(|pane, content| {
        matches!(content, PaneContent::Note { note: Some(_), .. }) && !editing.contains(&pane)
    });
    drop(editing);
    if let Some(pane) = reused.or_else(|| launch_target(app)) {
        let mut layout = layout.write();
        layout.set_content(
            pane,
            PaneContent::Note {
                project: project.clone(),
                agent: agent.to_owned(),
                note,
            },
        );
        layout.focus(pane);
    }
}

fn editor_label(editor: Editor) -> &'static str {
    match editor {
        Editor::User => "a person",
        Editor::Agent => "an agent (not reviewed)",
    }
}

/// Where a revision came from, beyond who wrote it, as one line.
fn provenance_label(provenance: &knowledge::Provenance) -> String {
    let mut parts = Vec::new();
    if let Some(commit) = &provenance.commit {
        parts.push(format!("at {}", commit.get(..12).unwrap_or(commit)));
    }
    if let Some(workspace) = &provenance.workspace {
        parts.push(format!("in workspace {workspace}"));
    }
    parts.join(" ")
}

/// Tags and whether a note is on demand, as one line.
fn tags_label(tags: &[String], on_demand: bool) -> String {
    let mut label = if tags.is_empty() {
        "none".to_owned()
    } else {
        tags.join(", ")
    };
    if on_demand {
        label.push_str(" (on demand)");
    }
    label
}

/// A note's sources as one line.
fn sources_label(sources: &[String]) -> String {
    if sources.is_empty() {
        "none".to_owned()
    } else {
        sources.join(", ")
    }
}

/// What one gateway agent listed.
pub type Fetched = (String, Result<Listing, String>);

/// One section of a project's notes in the sidebar: the gateway agents that share a scope, and
/// its notes, or one agent whose notes cannot be read.
#[derive(Debug, Clone, PartialEq)]
struct Section {
    /// `None` when the notes cannot be read, so the scope is not known.
    scope: Option<String>,
    agents: Vec<String>,
    notes: Result<Vec<NoteSummary>, String>,
}

/// What `fetched` shows, agents with the same scope together, in the order
/// they were declared.
fn sections(fetched: &[Fetched]) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for (agent, listed) in fetched {
        match listed {
            Ok(listing) => {
                let shared = sections
                    .iter_mut()
                    .find(|section| section.scope.as_deref() == Some(listing.scope.as_str()));
                match shared {
                    Some(section) => section.agents.push(agent.clone()),
                    None => sections.push(Section {
                        scope: Some(listing.scope.clone()),
                        agents: vec![agent.clone()],
                        notes: Ok(listing.notes.clone()),
                    }),
                }
            }
            Err(error) => sections.push(Section {
                scope: None,
                agents: vec![agent.clone()],
                notes: Err(error.clone()),
            }),
        }
    }
    sections
}

/// What each project's gateway agents last listed, kept by
/// [`FollowKnowledge`].
pub type KnowledgeListings = Signal<HashMap<ProjectId, Vec<Fetched>>>;

/// Where `workspace`'s agent keeps its notes.
fn resolve(spec: &AgentSpec, workspace: &Workspace) -> Result<KnowledgeEndpoint, String> {
    crate::follow::found(
        KnowledgeEndpoint::resolve(spec, ukai_acp::system_lookup),
        || {
            format!(
                "agent `{}` is not a gateway agent, so it keeps no knowledge",
                workspace.agent
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(scope: &str, names: &[&str]) -> Result<Listing, String> {
        Ok(Listing {
            scope: scope.to_owned(),
            notes: names
                .iter()
                .map(|name| NoteSummary {
                    name: (*name).to_owned(),
                    description: String::new(),
                    tags: Vec::new(),
                    on_demand: false,
                    revision: 1,
                    updated: 0,
                    updated_by: Editor::User,
                    approved: None,
                })
                .collect(),
        })
    }

    #[test]
    fn agents_sharing_a_scope_share_a_section() {
        let fetched = vec![
            ("api".to_owned(), listing("plekti", &["build"])),
            ("down".to_owned(), Err("unreachable".to_owned())),
            ("web".to_owned(), listing("plekti", &["build"])),
            ("tool".to_owned(), listing("github.com/o/tool", &[])),
        ];
        let shown: Vec<(Option<String>, Vec<String>)> = sections(&fetched)
            .into_iter()
            .map(|section| (section.scope, section.agents))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    Some("plekti".to_owned()),
                    vec!["api".to_owned(), "web".to_owned()]
                ),
                (None, vec!["down".to_owned()]),
                (
                    Some("github.com/o/tool".to_owned()),
                    vec!["tool".to_owned()]
                ),
            ]
        );
    }
}
