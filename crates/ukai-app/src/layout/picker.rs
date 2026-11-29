//! What an empty pane offers to open.

use dioxus::prelude::*;
use ukai_core::launch::{self, Choice, Group, Status};
use ukai_core::{PaneId, ProjectId, ReportSource};

use super::open_agent;
use crate::icons::{Icon, Svg};
use crate::ports::{PortPrompt, open_browser};
use crate::projects::AppSignals;
use crate::report_pane::pick_report;
use crate::terminal_pane::open_terminal_in;

/// What an empty pane offers: a project, then any agent its configuration
/// declares, shown with the command or endpoint it starts.
#[component]
pub(super) fn Picker(pane: PaneId) -> Element {
    let app = use_context::<AppSignals>();
    let mut chosen = use_signal(|| app.projects.peek().selected().map(|p| p.id.clone()));
    let mut prompting = use_signal(|| false);
    let projects: Vec<(ProjectId, String)> = app
        .projects
        .read()
        .iter()
        .map(|project| (project.id.clone(), project.name()))
        .collect();
    let current = chosen
        .read()
        .clone()
        .filter(|id| projects.iter().any(|(p, _)| p == id))
        .or_else(|| projects.first().map(|(id, _)| id.clone()));
    let groups: Result<Vec<Group>, String> = match &current {
        None => Ok(Vec::new()),
        Some(id) => match app.configs.read().get(id) {
            Some(Ok(config)) => Ok(launch::groups(config, app.gateways.read().get(id))),
            Some(Err(error)) => Err(error.clone()),
            None => Ok(Vec::new()),
        },
    };

    rsx! {
        div { class: "pane-body picker",
            div { class: "picker-panel",
                h2 { "Open an agent" }
                if projects.is_empty() {
                    p { class: "muted", "Open a project from the sidebar to start." }
                } else {
                    if projects.len() > 1 {
                        div { class: "segmented",
                            for (id, name) in projects {
                                button {
                                    key: "{id}",
                                    class: if current.as_ref() == Some(&id) { "active" } else { "" },
                                    onclick: {
                                        let id = id.clone();
                                        move |_| chosen.set(Some(id.clone()))
                                    },
                                    "{name}"
                                }
                            }
                        }
                    } else if let Some((_, name)) = projects.first() {
                        p { class: "muted", "in {name}" }
                    }
                    match groups {
                        Err(error) => rsx! {
                            pre { class: "config-error", "{error}" }
                        },
                        Ok(groups) if groups.is_empty() => rsx! {
                            p { class: "muted",
                                "No agents for this project. Declare them, or a gateway, in its ukai.toml or in ~/.config/ukai/config.toml."
                            }
                        },
                        Ok(groups) => rsx! {
                            for Group { gateway, status, choices } in groups {
                                div { key: "{gateway:?}", class: "choice-group",
                                    if let Some(gateway) = &gateway {
                                        h3 { class: "choice-group-head",
                                            Svg { icon: Icon::Globe, size: 12 }
                                            "{gateway}"
                                        }
                                    }
                                    match status {
                                        Status::Loading => rsx! {
                                            p { class: "muted", "Asking the gateway for its agents…" }
                                        },
                                        Status::Failed(why) => rsx! {
                                            pre { class: "config-error", "{why}" }
                                        },
                                        Status::Ready if choices.is_empty() => rsx! {
                                            p { class: "muted", "The gateway serves no agents." }
                                        },
                                        Status::Ready => rsx! {
                                            div { class: "choices",
                                                for Choice { agent, name, line, badge, scope } in choices {
                                                    button {
                                                        key: "{agent}-{badge}",
                                                        class: "choice",
                                                        onclick: {
                                                            let project = current.clone();
                                                            let agent = agent.clone();
                                                            move |_| {
                                                                if let Some(project) = &project {
                                                                    open_agent(app, pane, project, &agent, scope);
                                                                }
                                                            }
                                                        },
                                                        span { class: "choice-head",
                                                            span { class: "name", "{name}" }
                                                            span { class: "badge", "{badge}" }
                                                        }
                                                        code { "{line}" }
                                                        span { class: "chevron",
                                                            Svg { icon: Icon::Chevron }
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                    }
                                }
                            }
                        },
                    }
                    if let Some(project) = current {
                        div { class: "open-other",
                            button {
                                class: "outline open-file",
                                title: "Show an HTML report or image from this project",
                                onclick: {
                                    let project = project.clone();
                                    move |_| pick_report(app, Some(pane), project.clone())
                                },
                                Svg { icon: Icon::Document }
                                "Open report or image…"
                            }
                            button {
                                class: "outline open-file",
                                title: "Open a shell in this project's root",
                                onclick: {
                                    let project = project.clone();
                                    move |_| open_terminal_in(app, pane, &project, &ReportSource::Project)
                                },
                                Svg { icon: Icon::Terminal }
                                "Open a terminal"
                            }
                            button {
                                class: "outline open-file",
                                title: "Show a page served on a port of this machine",
                                onclick: move |_| prompting.toggle(),
                                Svg { icon: Icon::Globe }
                                "Open a local port…"
                            }
                        }
                        if prompting() {
                            PortPrompt {
                                on_open: {
                                    let project = project.clone();
                                    move |(port, path): (u16, String)| {
                                        open_browser(app, pane, &project, port, path, ReportSource::Project);
                                    }
                                },
                                on_cancel: move |()| prompting.set(false),
                            }
                        }
                    }
                }
            }
        }
    }
}
