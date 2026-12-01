//! The command palette (`palette`, `mod+k` by default): one fuzzy search over open panes, the
//! agents every project can launch, their reports and flows, what each
//! project's checkout shows (its changes, a terminal), and the commands. A
//! command that has a shortcut runs what the shortcut runs
//! (`shortcuts::perform`), and shows its keys.
//!
//! Report panes are native views above the DOM, so they hide while the
//! palette is open (see `report_pane`).

use std::path::PathBuf;

use dioxus::prelude::*;
use ukai_core::sidebar::Column;
use ukai_core::{PaneContent, PaneId, ProjectId, ReportSource, keymap, palette};
use ukai_domain::report;

use crate::icons::{Icon, Svg};
use crate::layout::{launch_agent, open_report, pane_label};
use crate::projects::{AppSignals, Paths, is_gateway_agent, pick_and_add_project, project_context};
use crate::remote_reports::Listing;
use crate::shortcuts::{Shortcuts, use_ime};
use crate::text_field::use_text_field;

/// Rows shown at once; the query narrows the rest.
const LIMIT: usize = 50;

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Focus(PaneId),
    Launch(ProjectId, String),
    Report(ProjectId, PathBuf, ReportSource),
    Flow(ProjectId, ReportSource, String),
    Changes(ProjectId),
    Terminal(ProjectId),
    Overview,
    /// What the shortcut for it does.
    Key(keymap::Action),
    StopWorkspace,
    RefreshSession,
    OpenProject,
}

/// The commands that have a shortcut, as the palette names them.
const KEYED: [(&str, keymap::Action); 10] = [
    ("New tab", keymap::Action::NewTab),
    ("Split right", keymap::Action::SplitRight),
    ("Split down", keymap::Action::SplitDown),
    ("Close pane", keymap::Action::ClosePane),
    ("Next tab", keymap::Action::NextTab),
    ("Previous tab", keymap::Action::PrevTab),
    ("Next pane", keymap::Action::NextPane),
    ("Previous pane", keymap::Action::PrevPane),
    (
        "Toggle workspaces column",
        keymap::Action::ToggleColumn(Column::Tree),
    ),
    (
        "Toggle workspace detail column",
        keymap::Action::ToggleColumn(Column::Detail),
    ),
];

#[derive(Debug, Clone, PartialEq)]
struct Item {
    kind: &'static str,
    label: String,
    detail: String,
    action: Action,
}

/// Everything the palette offers, gathered when it opens.
fn items(app: AppSignals, shortcuts: &Shortcuts) -> Vec<Item> {
    let layout = app.layout.peek();
    let projects = app.projects.peek();
    let configs = app.configs.peek();
    let mut items = Vec::new();
    for (tab, panes) in layout.tabs().iter().map(|t| t.root.panes()).enumerate() {
        for pane in panes {
            if pane == layout.focused()
                || matches!(layout.content(pane), Some(PaneContent::Empty) | None)
            {
                continue;
            }
            let (project, label) = pane_label(&layout, &projects, &app.schedule_names.peek(), pane);
            items.push(Item {
                kind: "Go to",
                label,
                detail: match project {
                    Some(project) => format!("{project} · tab {}", tab + 1),
                    None => format!("tab {}", tab + 1),
                },
                action: Action::Focus(pane),
            });
        }
    }
    for project in projects.iter() {
        if let Some(Ok(config)) = configs.get(&project.id) {
            for agent in config.agents.keys() {
                items.push(Item {
                    kind: "Open agent",
                    label: agent.clone(),
                    detail: project.name(),
                    action: Action::Launch(project.id.clone(), agent.clone()),
                });
            }
        }
    }
    for project in projects.iter() {
        if let Ok(context) = project_context(&projects, &configs, &project.id) {
            for path in report::list(&context.root, &context.config.reports) {
                items.push(Item {
                    kind: "Open report",
                    label: path.display().to_string(),
                    detail: project.name(),
                    action: Action::Report(project.id.clone(), path, ReportSource::Project),
                });
            }
        }
    }
    // What the gateway agents' workspaces last listed; `remote_reports`
    // keeps it, so the palette does not wait on the network to open.
    for (workspace, listing) in app.reports.peek().iter() {
        let (Listing::Reports(paths, _) | Listing::Saved { paths, .. }) = listing else {
            continue;
        };
        let project = projects
            .get(&workspace.project)
            .map_or_else(|| workspace.project.to_string(), |project| project.name());
        for path in paths {
            items.push(Item {
                kind: "Open report",
                label: path.display().to_string(),
                detail: format!("{project} · {}", workspace.label()),
                action: Action::Report(workspace.project.clone(), path.clone(), workspace.source()),
            });
        }
    }
    for (project, place, run) in crate::flows::listed_runs(app) {
        let name = projects
            .get(&project)
            .map_or_else(|| project.to_string(), |project| project.name());
        items.push(Item {
            kind: "Open flow",
            detail: match place.agent() {
                Some(agent) => format!("{name} · {agent} · {}", run.state.name()),
                None => format!("{name} · {}", run.state.name()),
            },
            label: run.id.clone(),
            action: Action::Flow(project, place, run.id),
        });
    }
    let command = |label: &str, action, shortcut: Option<keymap::Action>| Item {
        kind: "Command",
        label: label.to_owned(),
        detail: shortcut
            .and_then(|shortcut| shortcuts.keymap.hint(shortcut))
            .unwrap_or_default(),
        action,
    };
    for project in projects.iter() {
        items.extend([
            Item {
                kind: "Open changes",
                label: project.name(),
                detail: "this machine".to_owned(),
                action: Action::Changes(project.id.clone()),
            },
            Item {
                kind: "Open terminal",
                label: project.name(),
                detail: "this machine".to_owned(),
                action: Action::Terminal(project.id.clone()),
            },
        ]);
    }
    items.extend(
        KEYED
            .into_iter()
            .map(|(label, key)| command(label, Action::Key(key), Some(key))),
    );
    items.extend([
        command("Open metrics overview", Action::Overview, None),
        command("Open project…", Action::OpenProject, None),
    ]);
    if crate::agent_pane::can_refresh(app, layout.focused()) {
        items.push(command(
            "Refresh this session from the agent",
            Action::RefreshSession,
            None,
        ));
    }
    if let Some(PaneContent::Agent { project, agent, .. }) = layout.content(layout.focused())
        && is_gateway_agent(&configs, project, agent)
    {
        items.push(command(
            "Stop this workspace's pod…",
            Action::StopWorkspace,
            None,
        ));
    }
    items
}

fn perform(app: AppSignals, paths: &Paths, action: Action) {
    let mut layout = app.layout;
    let focused = layout.peek().focused();
    match action {
        Action::Focus(pane) => layout.write().focus(pane),
        Action::Launch(project, agent) => launch_agent(app, &project, &agent, None),
        Action::Report(project, path, source) => open_report(app, &project, path, source),
        Action::Flow(project, place, run) => crate::flows::open_flow(app, &project, &place, &run),
        Action::Changes(project) => {
            crate::diff_pane::open_diff(app, &project, &ReportSource::Project);
        }
        Action::Terminal(project) => {
            crate::terminal_pane::open_terminal(app, &project, &ReportSource::Project);
        }
        Action::Overview => crate::metrics_pane::open_overview(app),
        Action::Key(key) => crate::shortcuts::perform(app, key),
        Action::StopWorkspace => crate::agent_pane::stop_workspace(app, focused),
        Action::RefreshSession => crate::agent_pane::refresh(app, focused),
        Action::OpenProject => pick_and_add_project(paths.clone(), app),
    }
}

#[component]
pub fn Palette() -> Element {
    let app = use_context::<AppSignals>();
    let paths = use_context::<Paths>();
    let shortcuts = use_context::<Shortcuts>();
    let all = use_hook(|| items(app, &shortcuts));
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| 0_usize);
    let ime = use_ime();
    let field = use_text_field(move || query.cloned());
    let mut open = app.palette;

    let matches: Vec<Item> = palette::filter(
        &query.read(),
        all.iter().map(|item| {
            (
                format!("{} {} {}", item.kind, item.label, item.detail),
                item.clone(),
            )
        }),
    )
    .into_iter()
    .take(LIMIT)
    .collect();
    let current = selected().min(matches.len().saturating_sub(1));

    let mut close = move || {
        open.set(false);
        // Give the keyboard back to the app's shortcuts.
        document::eval("document.querySelector('.shell')?.focus()");
    };
    let run = {
        let paths = paths.clone();
        move |action: Action| {
            close();
            perform(app, &paths, action);
        }
    };
    let on_key = {
        let matches = matches.clone();
        let mut run = run.clone();
        move |event: KeyboardEvent| {
            if ime.composing(&event) {
                event.stop_propagation();
                return;
            }
            let mut step = |delta: isize| {
                let len = matches.len().max(1);
                let next = (current as isize + delta).rem_euclid(len as isize);
                selected.set(next as usize);
                document::eval(
                    "requestAnimationFrame(() => document.querySelector('.palette-item.selected')?.scrollIntoView({ block: 'nearest' }))",
                );
            };
            match event.key() {
                Key::ArrowDown => step(1),
                Key::ArrowUp => step(-1),
                Key::Escape => close(),
                Key::Enter => {
                    if let Some(item) = matches.get(current) {
                        run(item.action.clone());
                    }
                }
                _ => return,
            }
            event.prevent_default();
            event.stop_propagation();
        }
    };

    rsx! {
        div { class: "palette-backdrop", onclick: move |_| close(),
            div {
                class: "palette",
                onclick: move |event| event.stop_propagation(),
                div { class: "palette-input",
                    Svg { icon: Icon::Search }
                    input {
                        r#type: "text",
                        placeholder: "Go to a pane, open an agent or report, run a command",
                        id: field.id(),
                        spellcheck: "false",
                        onmounted: move |event| async move {
                            field.mounted();
                            let _ = event.set_focus(true).await;
                        },
                        oninput: move |event| {
                            field.typed(&event.value());
                            query.set(event.value());
                            selected.set(0);
                        },
                        oncompositionend: move |_| ime.end(),
                        onkeyup: move |_| ime.settle(),
                        onkeydown: on_key,
                    }
                }
                div { class: "palette-list",
                    if matches.is_empty() {
                        div { class: "palette-empty muted", "No matches" }
                    }
                    for (index, item) in matches.into_iter().enumerate() {
                        div {
                            key: "{index}-{item.kind}-{item.label}-{item.detail}",
                            class: if index == current { "palette-item selected" } else { "palette-item" },
                            onmouseenter: move |_| selected.set(index),
                            onclick: {
                                let mut run = run.clone();
                                let action = item.action.clone();
                                move |_| run(action.clone())
                            },
                            span { class: "kind", "{item.kind}" }
                            span { class: "label", "{item.label}" }
                            span { class: "detail", "{item.detail}" }
                        }
                    }
                }
            }
        }
    }
}
