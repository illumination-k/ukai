//! The notes in the sidebar: every project's, read over and over, and one
//! project's as a tree.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus::prelude::*;
use ukai_core::sidebar::{Fold, Node};
use ukai_core::{PaneContent, ProjectId};
use ukai_domain::knowledge::NoteSummary;

use super::{LIST_EVERY, Section, open_note, resolve, sections};
use crate::follow::{Endpoints, list_gateway_agents, poll};
use crate::icons::{Icon, Svg};
use crate::projects::AppSignals;
use crate::schedules::{local_now, when_unix};
use crate::sidebar::Head;

/// Reads the notes of every project's gateway agents, over and over, so the
/// sidebar can say what awaits review while it is folded. Rendered once by
/// the app; it draws nothing.
#[component]
pub fn FollowKnowledge() -> Element {
    let app = use_context::<AppSignals>();
    let mut listings = app.knowledge;
    use_future(move || {
        let endpoints = Rc::new(RefCell::new(Endpoints::new(resolve)));
        poll(app.knowledge_revision, LIST_EVERY, move || {
            let endpoints = endpoints.clone();
            async move {
                let fetched: HashMap<_, _> =
                    list_gateway_agents(app, &endpoints, async |endpoint| {
                        endpoint.list().await.map_err(|error| error.to_string())
                    })
                    .await
                    .into_iter()
                    .map(|(project, _, listed)| (project, listed))
                    .collect();
                if *listings.peek() != fetched {
                    listings.set(fetched);
                }
            }
        })
    });
    rsx! {}
}

/// How many notes of `sections` wait for the user's review.
fn awaiting(sections: &[Section]) -> usize {
    sections
        .iter()
        .filter_map(|section| section.notes.as_ref().ok())
        .flatten()
        .filter(|note| note.awaits_review())
        .count()
}

/// A project's notes in the sidebar, under each scope its gateway agents
/// share when there are several.
#[component]
pub fn KnowledgeNode(project: ProjectId, depth: u8) -> Element {
    let app = use_context::<AppSignals>();
    let sections = sections(
        app.knowledge
            .read()
            .get(&project)
            .map(Vec::as_slice)
            .unwrap_or_default(),
    );
    let fold = Fold::new(&project, Node::Knowledge);
    let open = app.folds.read().is_open(&fold);
    let focused = match app.layout.read().content(app.layout.read().focused()) {
        Some(PaneContent::Note { agent, note, .. }) => Some((agent.clone(), note.clone())),
        _ => None,
    };
    let now = local_now();
    let review = awaiting(&sections);
    let (marker, meta) = match (review, sections.as_slice()) {
        (0, [only]) => (None, only.scope.clone().unwrap_or_default()),
        (0, _) => (None, String::new()),
        (n, _) => (Some("attention"), format!("{n} to review")),
    };
    let single = match sections.as_slice() {
        [only] => only.agents.first().cloned(),
        _ => None,
    };

    rsx! {
        Head {
            fold,
            depth,
            icon: Icon::Book,
            label: "Knowledge",
            meta,
            marker,
            title: "Notes the gateway keeps for its agents, outside the repository",
            if let Some(agent) = single.clone() {
                button {
                    class: "icon",
                    title: "New note",
                    onclick: {
                        let project = project.clone();
                        move |event: MouseEvent| {
                            event.stop_propagation();
                            open_note(app, &project, &agent, None);
                        }
                    },
                    Svg { icon: Icon::Plus }
                }
            }
        }
        if open {
            if sections.is_empty() {
                p {
                    class: "muted hint tree-hint",
                    style: "--depth: {depth + 1}",
                    "Listing…"
                }
            }
            for section in sections {
                {
                    let first = section.agents.first().cloned().unwrap_or_default();
                    let label = match &section.scope {
                        Some(scope) => format!("{scope} · {}", section.agents.join(", ")),
                        None => first.clone(),
                    };
                    let shown = focused
                        .as_ref()
                        .filter(|(agent, _)| section.agents.contains(agent))
                        .and_then(|(_, note)| note.clone());
                    let inner = if single.is_some() { depth + 1 } else { depth + 2 };
                    rsx! {
                        if single.is_none() {
                            div {
                                key: "head-{label}",
                                class: "row tree-subhead",
                                style: "--depth: {depth + 1}",
                                title: "Agents sharing these notes",
                                span { class: "name", "{label}" }
                                span { class: "row-actions",
                                    button {
                                        class: "icon",
                                        title: "New note",
                                        onclick: {
                                            let project = project.clone();
                                            let first = first.clone();
                                            move |_| open_note(app, &project, &first, None)
                                        },
                                        Svg { icon: Icon::Plus }
                                    }
                                }
                            }
                        }
                        match section.notes {
                            Err(error) => rsx! {
                                p {
                                    key: "error-{label}",
                                    class: "muted hint tree-hint",
                                    style: "--depth: {inner}",
                                    title: "{error}",
                                    "Cannot read notes: {error}"
                                }
                            },
                            Ok(list) if list.is_empty() => rsx! {
                                p {
                                    key: "empty-{label}",
                                    class: "muted hint tree-hint",
                                    style: "--depth: {inner}",
                                    "No notes yet. Agents write what they learn here."
                                }
                            },
                            Ok(list) => rsx! {
                                for note in list {
                                    NoteRow {
                                        key: "{label}-{note.name}",
                                        project: project.clone(),
                                        agent: first.clone(),
                                        focused: shown.as_deref() == Some(note.name.as_str()),
                                        updated: when_unix(note.updated, now),
                                        depth: inner,
                                        note,
                                    }
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn NoteRow(
    project: ProjectId,
    agent: String,
    note: NoteSummary,
    focused: bool,
    updated: String,
    depth: u8,
) -> Element {
    let app = use_context::<AppSignals>();
    let waits = note.awaits_review();
    let mut title = note.description.clone();
    if !note.tags.is_empty() {
        title.push_str(&format!(" · {}", note.tags.join(", ")));
    }
    if note.on_demand {
        title.push_str(" · on demand");
    }
    if waits {
        title.push_str(&format!(" · revision {} awaits your review", note.revision));
    }
    rsx! {
        div {
            class: if focused { "row schedule-row focused" } else { "row schedule-row" },
            style: "--depth: {depth}",
            title: "{title}",
            onclick: move |_| open_note(app, &project, &agent, Some(note.name.clone())),
            if waits {
                span { class: "dot attention" }
            }
            span { class: "name", "{note.name}" }
            for tag in note.tags.iter().take(2) {
                span { key: "{tag}", class: "badge", "{tag}" }
            }
            span { class: "meta",
                if waits {
                    "review"
                } else {
                    "{updated}"
                }
            }
        }
    }
}
