//! The tab bar: one tab per pane tree, with the state of its agents.

use dioxus::prelude::*;
use ukai_core::PaneId;
use ukai_core::keymap::Action;
use ukai_core::sidebar::Column;

use super::{Drag, pane_label};
use crate::agent_pane::{Sessions, agent_status, session_title};
use crate::alert::is_unread;
use crate::icons::{Icon, Svg};
use crate::projects::AppSignals;
use crate::shortcuts::Shortcuts;

#[component]
pub(super) fn TabBar() -> Element {
    let app = use_context::<AppSignals>();
    let shortcuts = use_context::<Shortcuts>();
    let mut layout = app.layout;
    let moving = app.drag.read().as_ref().and_then(Drag::moving);
    // A memo: the tabs name their sessions and show their state, read from
    // transcripts that change with every chunk an agent streams.
    let tabs = use_memo(move || {
        let current = layout.read();
        let projects = app.projects.read();
        let schedules = app.schedule_names.read();
        let tabs: Vec<_> = current
            .tabs()
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let panes = tab.root.panes();
                let label = panes.first().map_or_else(
                    || "New tab".to_owned(),
                    |pane| pane_label(&current, &projects, &schedules, *pane).1,
                );
                // An agent's tab reads as what its session is about.
                let (label, hint) = match panes
                    .first()
                    .and_then(|pane| session_title(app.sessions, *pane))
                {
                    Some(title) => (title.clone(), format!("{label} · {title}")),
                    None => (label.clone(), label),
                };
                let unread = panes.iter().any(|pane| is_unread(app.sessions, *pane));
                (
                    index,
                    label,
                    hint,
                    panes.len(),
                    tab_state(app.sessions, &panes),
                    unread,
                )
            })
            .collect();
        (tabs, current.active())
    });
    let (tabs, active) = tabs();

    let mut sidebar_hidden = app.sidebar_hidden;

    rsx! {
        nav { class: "tabbar",
            for (column, icon, name) in [
                (Column::Tree, Icon::Sidebar, "workspaces"),
                (Column::Detail, Icon::SidebarDetail, "workspace detail"),
            ]
            {
                button {
                    key: "{name}",
                    class: if sidebar_hidden().is_hidden(column) { "icon sidebar-toggle" } else { "icon sidebar-toggle open" },
                    title: shortcuts
                        .title(
                            &if sidebar_hidden().is_hidden(column) {
                                format!("Show {name} column")
                            } else {
                                format!("Hide {name} column")
                            },
                            Action::ToggleColumn(column),
                        ),
                    onclick: move |_| sidebar_hidden.write().toggle(column),
                    Svg { icon }
                }
            }
            for (index, label, hint, count, state, unread) in tabs {
                div {
                    key: "{index}",
                    title: "{hint}",
                    class: match (index == active, unread) {
                        (true, _) => "tab active",
                        (false, true) => "tab unread",
                        (false, false) => "tab",
                    },
                    onclick: move |_| layout.write().select_tab(index),
                    onmouseup: move |_| {
                        if let Some(pane) = moving {
                            layout.write().move_to_tab(pane, Some(index));
                        }
                    },
                    if let Some(state) = state {
                        span { class: "dot {state}" }
                    }
                    span { class: "name", "{label}" }
                    if count > 1 {
                        span { class: "count", "{count}" }
                    }
                    button {
                        class: "icon close",
                        title: "Close tab",
                        onclick: move |event| {
                            event.stop_propagation();
                            close_tab(app, index);
                        },
                        Svg { icon: Icon::Close, size: 12 }
                    }
                }
            }
            button {
                class: "icon new-tab",
                title: if moving.is_some() { "Move to a new tab".to_owned() } else { shortcuts.title("New tab", Action::NewTab) },
                onclick: move |_| {
                    layout.write().new_tab();
                },
                onmouseup: move |_| {
                    if let Some(pane) = moving {
                        layout.write().move_to_tab(pane, None);
                    }
                },
                Svg { icon: Icon::Plus }
            }
        }
    }
}

/// The state a tab shows: that of its most pressing agent pane.
fn tab_state(sessions: Sessions, panes: &[PaneId]) -> Option<&'static str> {
    const ORDER: [&str; 6] = ["attention", "closed", "busy", "background", "ready", "idle"];
    panes
        .iter()
        .filter(|pane| sessions.peek().contains_key(pane))
        .map(|pane| agent_status(sessions, *pane).0)
        .min_by_key(|state| ORDER.iter().position(|s| s == state))
}

fn close_tab(app: AppSignals, index: usize) {
    let AppSignals {
        mut layout,
        mut sessions,
        ..
    } = app;
    let removed = layout.write().close_tab(index);
    let mut sessions = sessions.write();
    for pane in removed {
        sessions.remove(&pane);
    }
}
