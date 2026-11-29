//! The schedules in the sidebar: every project's, read over and over, and
//! one project's as a tree.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus::prelude::*;
use ukai_core::sidebar::{Fold, Node};
use ukai_core::{PaneContent, ProjectId};
use ukai_domain::schedule::{Outcome, ScheduleInfo};

use super::{LIST_EVERY, Listing, local_now, open_schedule, resolve, state_of};
use crate::alert;
use crate::follow::{Endpoints, list_gateway_agents, poll};
use crate::icons::{Icon, Svg};
use crate::projects::AppSignals;
use crate::sidebar::Head;

/// Reads the schedules of every project's gateway agents, over and over,
/// and announces the runs that failed meanwhile. Rendered once by the app,
/// so the sidebar's badges and the notices go on while it is folded; it
/// draws nothing.
#[component]
pub fn FollowSchedules() -> Element {
    let app = use_context::<AppSignals>();
    let mut listings = app.schedules;
    use_future(move || {
        let endpoints = Rc::new(RefCell::new(Endpoints::new(resolve)));
        // The run each schedule last showed, so a failure is announced once.
        let seen = Rc::new(RefCell::new(HashMap::<String, i64>::new()));
        poll(app.schedule_revision, LIST_EVERY, move || {
            let endpoints = endpoints.clone();
            let seen = seen.clone();
            async move {
                let found = list_gateway_agents(app, &endpoints, async |endpoint| {
                    endpoint.list().await.map_err(|error| error.to_string())
                })
                .await;
                let mut fetched = HashMap::new();
                for (project, name, listed) in found {
                    remember(app, &listed, &mut seen.borrow_mut(), &name);
                    fetched.insert(project, listed);
                }
                if *listings.peek() != fetched {
                    listings.set(fetched);
                }
            }
        })
    });
    rsx! {}
}

/// What the folded node says of a project's schedules: the dot, and how
/// many failed last time or whether one is running.
fn summary(listings: &[Listing]) -> (Option<&'static str>, String) {
    let infos = || {
        listings
            .iter()
            .filter_map(|(_, listed)| listed.as_ref().ok())
            .flatten()
    };
    let outcome = |info: &&ScheduleInfo| info.last_run.as_ref().map(|run| run.outcome.clone());
    let failed = infos()
        .filter(|info| matches!(outcome(info), Some(Outcome::Failed { .. })))
        .count();
    if failed > 0 {
        return (Some("closed"), format!("{failed} failed"));
    }
    if infos().any(|info| outcome(&info) == Some(Outcome::Running)) {
        return (Some("busy"), "running".to_owned());
    }
    if listings.iter().any(|(_, listed)| listed.is_err()) {
        return (None, "unreachable".to_owned());
    }
    let count = infos().count();
    (
        None,
        if count == 0 {
            String::new()
        } else {
            count.to_string()
        },
    )
}

/// A project's schedules in the sidebar, under each of its gateway agents
/// when it has several.
#[component]
pub fn ScheduleNode(project: ProjectId, gateways: Vec<String>, depth: u8) -> Element {
    let app = use_context::<AppSignals>();
    let listings = app
        .schedules
        .read()
        .get(&project)
        .cloned()
        .unwrap_or_default();
    let fold = Fold::new(&project, Node::Schedules);
    let open = app.folds.read().is_open(&fold);
    let now = local_now();
    let focused = match app.layout.read().content(app.layout.read().focused()) {
        Some(PaneContent::Schedule { schedule, .. }) => schedule.clone(),
        _ => None,
    };
    let (marker, meta) = summary(&listings);
    let single = match gateways.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    };

    rsx! {
        Head {
            fold,
            depth,
            icon: Icon::History,
            label: "Schedules",
            meta,
            marker,
            title: "Commands and prompts the gateway runs on a schedule, while ukai is closed too",
            if let Some(agent) = single.clone() {
                button {
                    class: "icon",
                    title: "New schedule on {agent}",
                    onclick: {
                        let project = project.clone();
                        move |event: MouseEvent| {
                            event.stop_propagation();
                            open_schedule(app, &project, &agent, None);
                        }
                    },
                    Svg { icon: Icon::Plus }
                }
            }
        }
        if open {
            for agent in gateways {
                {
                    let listed = listings
                        .iter()
                        .find(|(a, _)| *a == agent)
                        .map(|(_, listed)| listed.clone());
                    let inner = if single.is_some() { depth + 1 } else { depth + 2 };
                    rsx! {
                        if single.is_none() {
                            div {
                                key: "head-{agent}",
                                class: "row tree-subhead",
                                style: "--depth: {depth + 1}",
                                span { class: "name", "{agent}" }
                                span { class: "row-actions",
                                    button {
                                        class: "icon",
                                        title: "New schedule on {agent}",
                                        onclick: {
                                            let project = project.clone();
                                            let agent = agent.clone();
                                            move |_| open_schedule(app, &project, &agent, None)
                                        },
                                        Svg { icon: Icon::Plus }
                                    }
                                }
                            }
                        }
                        match listed {
                            None => rsx! {
                                p {
                                    key: "none-{agent}",
                                    class: "muted hint tree-hint",
                                    style: "--depth: {inner}",
                                    "Listing…"
                                }
                            },
                            Some(Err(error)) => rsx! {
                                p {
                                    key: "error-{agent}",
                                    class: "muted hint tree-hint",
                                    style: "--depth: {inner}",
                                    title: "{error}",
                                    "Cannot read schedules: {error}"
                                }
                            },
                            Some(Ok(list)) if list.is_empty() => rsx! {
                                p {
                                    key: "empty-{agent}",
                                    class: "muted hint tree-hint",
                                    style: "--depth: {inner}",
                                    "No schedules yet."
                                }
                            },
                            Some(Ok(list)) => rsx! {
                                for info in list {
                                    ScheduleRow {
                                        key: "{info.schedule.id}",
                                        project: project.clone(),
                                        focused: focused.as_deref() == Some(info.schedule.id.as_str()),
                                        state: state_of(&info, now),
                                        depth: inner,
                                        info,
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
fn ScheduleRow(
    project: ProjectId,
    info: ScheduleInfo,
    focused: bool,
    state: (&'static str, String),
    depth: u8,
) -> Element {
    let app = use_context::<AppSignals>();
    let (dot, label) = state;
    let title = info.schedule.spec.name.clone();
    rsx! {
        div {
            class: if focused { "row schedule-row focused" } else { "row schedule-row" },
            style: "--depth: {depth}",
            title: "{title} · {label}",
            onclick: move |_| {
                open_schedule(
                    app,
                    &project,
                    &info.schedule.agent,
                    Some(info.schedule.id.clone()),
                )
            },
            span { class: "dot {dot}" }
            span { class: "name", "{title}" }
            span { class: "meta", "{label}" }
        }
    }
}

/// Keep the names for pane titles, and announce runs that failed since the
/// last listing while the window is in the background.
fn remember(app: AppSignals, fetched: &[Listing], seen: &mut HashMap<String, i64>, source: &str) {
    let mut names = app.schedule_names;
    for (_, listed) in fetched {
        let Ok(list) = listed else {
            continue;
        };
        for info in list {
            let id = &info.schedule.id;
            if names.peek().get(id) != Some(&info.schedule.spec.name) {
                names
                    .write()
                    .insert(id.clone(), info.schedule.spec.name.clone());
            }
            let Some(run) = &info.last_run else {
                continue;
            };
            // A running run is looked at again once it ends.
            let key = if run.outcome == Outcome::Running {
                i64::MIN
            } else {
                run.started
            };
            let before = seen.insert(id.clone(), key);
            if let (Outcome::Failed { message }, Some(before)) = (&run.outcome, before)
                && before != key
            {
                alert::notify_if_away(
                    &format!("{} · {source}", info.schedule.spec.name),
                    &format!("Failed: {message}"),
                );
            }
        }
    }
}
