//! One pane: its header, what it shows, and where a dragged pane can go on it.

use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use ukai_core::keymap::Action;
use ukai_core::{Direction, PaneContent, PaneId, Side};

use super::{Drag, Picker, close_pane, pane_label};
use crate::agent_pane::{
    AgentView, HistoryMenu, agent_status, background_hint, refresh, refreshable, session_title,
    stop_workspace, use_session,
};
use crate::alert::{is_unread, mark_read};
use crate::browser_pane::BrowserView;
use crate::diff_pane::DiffPane;
use crate::flows::FlowPane;
use crate::icons::{Icon, Svg};
use crate::knowledge::NoteView;
use crate::metrics_pane::{MetricsOverview, MetricsPane};
use crate::projects::{AppSignals, is_gateway_agent, is_local_agent};
use crate::report_pane::{ReportView, delete_report, download_report};
use crate::schedules::ScheduleView;
use crate::secretary::{SecretaryPane, is_secretary};
use crate::shortcuts::Shortcuts;
use crate::terminal_pane::TerminalPane;

#[component]
pub(super) fn PaneView(pane: PaneId) -> Element {
    let app = use_context::<AppSignals>();
    let shortcuts = use_context::<Shortcuts>();
    let mut layout = app.layout;
    let (content, focused, (project, item)) = {
        let current = layout.read();
        (
            current.content(pane).cloned().unwrap_or(PaneContent::Empty),
            current.focused() == pane,
            pane_label(
                &current,
                &app.projects.read(),
                &app.schedule_names.read(),
                pane,
            ),
        )
    };
    let status = use_session(pane, agent_status);
    let status = matches!(content, PaneContent::Agent { .. }).then_some(status);
    let unread = is_unread(app.sessions, pane);
    let is_agent = status.is_some();
    let in_pod = matches!(
        &content,
        PaneContent::Agent { project, agent, .. }
            if is_gateway_agent(&app.configs.read(), project, agent)
    );
    // A local agent's turn ends with its connection, so it is not left.
    let mid_local_turn = use_session(pane, refreshable)
        .filter(|_| is_agent)
        .map(|busy| {
            busy && matches!(
                &content,
                PaneContent::Agent { project, agent, .. }
                    if is_local_agent(&app.configs.read(), project, agent)
            )
        });
    let session = use_session(pane, session_title);
    let background = use_session(pane, background_hint).unwrap_or_default();
    let mut drag = app.drag;
    let moving = drag.read().as_ref().and_then(Drag::moving);
    let class = match (focused, moving == Some(pane)) {
        (_, true) => "pane moving",
        (true, false) => "pane focused",
        (false, false) => "pane",
    };

    rsx! {
        section {
            class,
            onmousedown: move |_| {
                if layout.peek().focused() != pane {
                    layout.write().focus(pane);
                }
                mark_read(app.sessions, pane);
            },
            if let Some(moving) = moving.filter(|moving| *moving != pane) {
                DropZones { pane: moving, target: pane }
            }
            header {
                title: "Drag to move this pane",
                onmousedown: move |event: MouseEvent| {
                    if event.trigger_button() == Some(MouseButton::Primary) {
                        // Keep a drag from selecting the text it passes over.
                        event.prevent_default();
                        let point = event.client_coordinates();
                        drag.set(
                            Some(Drag::Pane {
                                pane,
                                from: (point.x, point.y),
                                moved: false,
                            }),
                        );
                    }
                },
                if let Some((state, _, _)) = &status {
                    span { class: "dot {state}" }
                }
                if let Some(project) = project {
                    span { class: "crumb", "{project}" }
                    span { class: "crumb-sep", "/" }
                }
                span { class: "title", "{item}" }
                if let Some(session) = session {
                    span { class: "session-title", title: "{session}", "{session}" }
                }
                if let Some((state, label, name)) = status {
                    span { class: "status {state}", title: "{background}", "{label}" }
                    if let Some(name) = name {
                        span { class: "agent-name", "{name}" }
                    }
                }
                if unread {
                    span { class: "unread-badge", "new" }
                }
                span { class: "spacer" }
                span { class: "pane-tools",
                    if is_agent {
                        HistoryMenu { pane }
                    }
                    if let Some(mid_local_turn) = mid_local_turn {
                        button {
                            class: "icon",
                            title: if mid_local_turn { "Stop the turn to refresh this session" } else { "Refresh this session from the agent" },
                            disabled: mid_local_turn,
                            onclick: move |_| refresh(app, pane),
                            Svg { icon: Icon::Reload }
                        }
                    }
                    if in_pod {
                        button {
                            class: "icon",
                            title: "Stop this workspace's pod…",
                            onclick: move |_| stop_workspace(app, pane),
                            Svg { icon: Icon::Power }
                        }
                    }
                    if let PaneContent::Report { project, path, source } = &content {
                        button {
                            class: "icon",
                            title: "Save a copy of this report…",
                            onclick: {
                                let (project, path, source) = (project.clone(), path.clone(), source.clone());
                                move |_| download_report(app, &project, &path, &source)
                            },
                            Svg { icon: Icon::Download }
                        }
                        button {
                            class: "icon",
                            title: "Delete this report…",
                            onclick: {
                                let (project, path, source) = (project.clone(), path.clone(), source.clone());
                                move |_| delete_report(app, &project, &path, &source, || {})
                            },
                            Svg { icon: Icon::Trash }
                        }
                    }
                    button {
                        class: "icon",
                        title: shortcuts.title("Split right", Action::SplitRight),
                        onclick: move |_| {
                            layout.write().split(pane, Direction::Horizontal);
                        },
                        Svg { icon: Icon::SplitRight }
                    }
                    button {
                        class: "icon",
                        title: shortcuts.title("Split down", Action::SplitDown),
                        onclick: move |_| {
                            layout.write().split(pane, Direction::Vertical);
                        },
                        Svg { icon: Icon::SplitDown }
                    }
                    button {
                        class: "icon",
                        title: shortcuts.title("Close pane", Action::ClosePane),
                        onclick: move |_| close_pane(app, pane),
                        Svg { icon: Icon::Close }
                    }
                }
            }
            match content {
                PaneContent::Empty => rsx! {
                    Picker { pane }
                },
                PaneContent::Agent {
                    session,
                    project,
                    agent,
                    ..
                } if is_secretary(app, &project, &agent) => rsx! {
                    SecretaryPane {
                        pane,
                        project,
                        agent,
                        has_saved_session: session.is_some(),
                    }
                },
                PaneContent::Agent { session, .. } => rsx! {
                    AgentView { pane, has_saved_session: session.is_some() }
                },
                PaneContent::Schedule { project, agent, schedule } => rsx! {
                    for (project, agent, schedule) in [(project, agent, schedule)] {
                        ScheduleView {
                            key: "{agent}-{schedule:?}",
                            pane,
                            project,
                            agent,
                            schedule,
                        }
                    }
                },
                PaneContent::Note { project, agent, note } => rsx! {
                    for (project, agent, note) in [(project, agent, note)] {
                        NoteView {
                            key: "{agent}-{note:?}",
                            pane,
                            project,
                            agent,
                            note,
                        }
                    }
                },
                PaneContent::Diff { project, place } => rsx! {
                    for (project, place) in [(project, place)] {
                        DiffPane {
                            key: "{project}-{place:?}",
                            pane,
                            project,
                            place,
                        }
                    }
                },
                PaneContent::MetricsOverview => rsx! {
                    MetricsOverview {}
                },
                PaneContent::Metrics { project, place } => rsx! {
                    for (project, place) in [(project, place)] {
                        MetricsPane { key: "{project}-{place:?}", project, place }
                    }
                },
                PaneContent::Flow { project, run, place } => rsx! {
                    for (project, run, place) in [(project, run, place)] {
                        FlowPane {
                            key: "{project}-{place:?}-{run}",
                            pane,
                            project,
                            run,
                            place,
                        }
                    }
                },
                PaneContent::Terminal { project, place } => rsx! {
                    for (project, place) in [(project, place)] {
                        TerminalPane {
                            key: "{project}-{place:?}",
                            pane,
                            project,
                            place,
                        }
                    }
                },
                PaneContent::Report { project, path, source } => rsx! {
                    ReportView {
                        pane,
                        project,
                        path,
                        source,
                    }
                },
                PaneContent::Browser { project, port, path, source } => rsx! {
                    BrowserView {
                        pane,
                        project,
                        port,
                        path,
                        source,
                    }
                },
            }
        }
    }
}

/// Where a dragged pane can go on `target`: beside it on one of its four
/// sides, or in its place (the two swap). Each edge strip previews the half
/// the pane would take.
#[component]
fn DropZones(pane: PaneId, target: PaneId) -> Element {
    let app = use_context::<AppSignals>();
    let mut layout = app.layout;
    let mut over = use_signal(|| None::<Option<Side>>);
    let zones = [
        ("left", Some(Side::Left)),
        ("right", Some(Side::Right)),
        ("top", Some(Side::Top)),
        ("bottom", Some(Side::Bottom)),
        ("center", None),
    ];
    let preview = over().map(|side| match side {
        Some(Side::Left) => "drop-preview left",
        Some(Side::Right) => "drop-preview right",
        Some(Side::Top) => "drop-preview top",
        Some(Side::Bottom) => "drop-preview bottom",
        None => "drop-preview center",
    });
    rsx! {
        div { class: "drop-zones",
            if let Some(preview) = preview {
                div { class: preview }
            }
            for (name, side) in zones {
                div {
                    key: "{name}",
                    class: "drop-zone {name}",
                    onmouseenter: move |_| over.set(Some(side)),
                    onmouseleave: move |_| {
                        if over.peek().as_ref() == Some(&side) {
                            over.set(None);
                        }
                    },
                    onmouseup: move |_| {
                        let mut layout = layout.write();
                        match side {
                            Some(side) => layout.move_pane(pane, target, side),
                            None => layout.swap_panes(pane, target),
                        };
                    },
                }
            }
        }
    }
}
