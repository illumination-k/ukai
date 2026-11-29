//! One entry of a pane's transcript.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use dioxus::prelude::*;
use ukai_acp::{FileDiff, PermissionChoice, PermissionId, ToolStatus};
use ukai_core::permission::{self, Answer, Asked, Origin, Saved};
use ukai_core::{Entry, PaneContent, PaneId, ProjectId, ReportSource, Sent, review, shell};
use ukai_domain::checkout::CommandOutput;
use ukai_domain::report::ReportKind;

use super::transcript::{pages, use_shared};
use super::use_review;
use crate::diff_view::DiffLines;
use crate::icons::{Icon, Svg};
use crate::layout::{launch_target, open_report};
use crate::markdown::{CopyButton, Markdown};
use crate::projects::AppSignals;
use crate::report_pane::project_relative;

/// An agent message, with a button that copies its text whole.
#[component]
fn AgentMessage(text: String) -> Element {
    rsx! {
        div { class: "agent-msg",
            div { class: "msg agent",
                Markdown { source: text.clone() }
            }
            div { class: "msg-actions",
                CopyButton { text }
            }
        }
    }
}

/// What a user's message carried: images as they are, files by name.
#[component]
pub(super) fn Attachments(attachments: Vec<Sent>) -> Element {
    let images = attachments.iter().filter(|sent| sent.image.is_some());
    let files = attachments.iter().filter(|sent| sent.image.is_none());
    rsx! {
        if images.clone().next().is_some() {
            div { class: "msg-images",
                for (index, sent) in images.enumerate() {
                    if let Some(url) = &sent.image {
                        img {
                            key: "{index}",
                            src: "{url}",
                            alt: "{sent.name}",
                            title: "{sent.name}",
                        }
                    }
                }
            }
        }
        if files.clone().next().is_some() {
            div { class: "msg-attachments",
                for (index, sent) in files.enumerate() {
                    span { key: "{index}", class: "chip",
                        Svg { icon: Icon::Paperclip, size: 11 }
                        span { class: "name", "{sent.name}" }
                    }
                }
            }
        }
    }
}

/// The agent of `pane` and the project it was opened in.
fn agent_of(app: AppSignals, pane: PaneId) -> Option<(ProjectId, String)> {
    match app.layout.peek().content(pane) {
        Some(PaneContent::Agent { project, agent, .. }) => Some((project.clone(), agent.clone())),
        _ => None,
    }
}

/// A permission request: its options while it waits, with buttons that also
/// save a rule for the project (`ukai_core::permission`), then its answer,
/// with a button to forget the saved rule that gave it.
#[component]
fn Permission(
    pane: PaneId,
    id: PermissionId,
    title: String,
    kind: Option<String>,
    options: Vec<PermissionChoice>,
    answer: Option<String>,
    rule: Option<Saved>,
) -> Element {
    let app = use_context::<AppSignals>();
    let sessions = app.sessions;
    let mut projects = app.projects;
    let Some(answer) = answer else {
        // What "always" would save, and the option it answers with.
        let always = permission::allowing(&options).zip(agent_of(app, pane)).map(
            |(option, (project, agent))| {
                let asked = Asked {
                    agent: &agent,
                    kind: kind.as_deref(),
                    title: &title,
                };
                let rules = [Some(Saved::this(asked)), Saved::kind(asked)];
                (option, project, rules)
            },
        );
        return rsx! {
            div { class: "permission pending",
                div { class: "permission-head",
                    span { class: "label", "Permission" }
                    span { class: "title", "{title}" }
                }
                div { class: "options",
                    for (index, option) in options.into_iter().enumerate() {
                        button {
                            key: "{option.id}",
                            class: if index == 0 { "small primary" } else { "small outline" },
                            onclick: move |_| {
                                let Some(session) = sessions.read().get(&pane).cloned() else {
                                    return;
                                };
                                if let Some(handle) = &session.handle {
                                    handle.resolve_permission(id, Some(option.id.clone()));
                                }
                                let mut transcript = session.transcript;
                                transcript.write().answer_permission(id, option.name.clone());
                            },
                            "{option.name}"
                        }
                    }
                }
                if let Some((option, project, rules)) = always {
                    div { class: "options always",
                        span { class: "hint", "Always allow in this project:" }
                        for (index, saved) in rules.into_iter().flatten().enumerate() {
                            button {
                                key: "{index}",
                                class: "small outline",
                                title: "Allow this now, and from now on answer the same for {saved.label()} without asking",
                                onclick: {
                                    let option = option.clone();
                                    let project = project.clone();
                                    let saved = saved.clone();
                                    move |_| {
                                        let Some(session) = sessions.read().get(&pane).cloned() else {
                                            return;
                                        };
                                        projects.write().allow_always(&project, saved.clone());
                                        if let Some(handle) = &session.handle {
                                            handle.resolve_permission(id, Some(option.id.clone()));
                                        }
                                        let answer = Answer {
                                            option: option.clone(),
                                            origin: Origin::Saved(saved.clone()),
                                        };
                                        let mut transcript = session.transcript;
                                        transcript.write().answer_permission_by(id, &answer);
                                    }
                                },
                                if index == 0 {
                                    "this"
                                } else {
                                    "{saved.label()}"
                                }
                            }
                        }
                    }
                }
            }
        };
    };
    // The rule that answered, while the project still has it.
    let forget = rule
        .zip(agent_of(app, pane))
        .filter(|(rule, (project, _))| projects.read().permissions(project).contains(rule));
    rsx! {
        div { class: "permission",
            div { class: "permission-head",
                span { class: "label", "Permission" }
                span { class: "title", "{title}" }
            }
            div { class: "answer",
                "→ {answer}"
                if let Some((rule, (project, _))) = forget {
                    button {
                        class: "small outline",
                        title: "Ask again for {rule.label()} in this project",
                        onclick: move |_| projects.write().forget_permission(&project, &rule),
                        "Forget"
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn EntryView(pane: PaneId, entry: Rc<Entry>) -> Element {
    let app = use_context::<AppSignals>();
    // A subagent's entries stay behind the `Rc`: they change with every
    // chunk the subagent streams.
    if let Entry::Tool {
        title,
        kind,
        status,
        children,
        ..
    } = &*entry
        && !children.is_empty()
    {
        return rsx! {
            Subagent {
                pane,
                title,
                kind,
                state: tool_state(*status),
                call: entry.clone(),
            }
        };
    }
    match Rc::unwrap_or_clone(entry) {
        Entry::User { text, attachments } => match ukai_domain::secretary::unmarked(&text) {
            // Sent by a secretary, not typed here: said so, and drawn apart.
            Some((secretary, prompt)) => rsx! {
                div { class: "msg user from-secretary",
                    span {
                        class: "from",
                        title: "Sent by the secretary agent `{secretary}`",
                        "Secretary"
                    }
                    "{prompt}"
                    Attachments { attachments }
                }
            },
            None => match ukai_domain::heartbeat::unmarked(&text) {
                // A heartbeat's prompt: said so, and folded, since it is the
                // same every time.
                Some((schedule, prompt)) => rsx! {
                    details { class: "msg user from-heartbeat",
                        summary { title: "Sent by the heartbeat schedule \"{schedule}\", not typed here",
                            span { class: "from", "Heartbeat" }
                            "{schedule}"
                        }
                        "{prompt}"
                    }
                },
                None => rsx! {
                    div { class: "msg user",
                        "{text}"
                        Attachments { attachments }
                    }
                },
            },
        },
        // A heartbeat that found nothing: a line, not a message.
        Entry::Agent { text } if ukai_domain::heartbeat::is_quiet(&text) => rsx! {
            div { class: "heartbeat-quiet", title: "{text}", "Heartbeat: nothing to report" }
        },
        Entry::Agent { text } => rsx! {
            AgentMessage { text }
        },
        Entry::Thought { text } => rsx! {
            Thought { text }
        },
        Entry::Tool {
            title,
            kind,
            status,
            diffs,
            ..
        } => {
            let state = tool_state(status);
            if diffs.is_empty() {
                return rsx! {
                    div { class: "tool {state}", title: "{kind} · {state}",
                        span { class: "tool-icon" }
                        span { class: "verb", "{kind}" }
                        span { class: "name", "{title}" }
                    }
                };
            }
            rsx! {
                ToolDiffs {
                    pane,
                    title,
                    kind,
                    state,
                    diffs,
                }
            }
        }
        Entry::Plan { items } => {
            let done = items.iter().filter(|item| item.done).count();
            rsx! {
                div { class: "plan",
                    div { class: "plan-head",
                        "Plan"
                        span { class: "count", "{done}/{items.len()}" }
                    }
                    ul {
                        for (index, item) in items.iter().enumerate() {
                            li {
                                key: "{index}",
                                class: if item.done { "done" } else if item.active { "active" } else { "" },
                                "{item.content}"
                            }
                        }
                    }
                }
            }
        }
        Entry::Permission {
            id,
            title,
            kind,
            options,
            answer,
            rule,
        } => rsx! {
            Permission {
                pane,
                id,
                title,
                kind,
                options,
                answer,
                rule,
            }
        },
        Entry::FileWritten { path } => {
            let report = written_report(app, pane, &path);
            rsx! {
                div { class: "tool done",
                    span { class: "tool-icon" }
                    span { class: "verb", "wrote" }
                    span { class: "name", "{path.display()}" }
                    if let Some((project, relative)) = report {
                        button {
                            class: "small outline open-report",
                            title: "Show it in a pane",
                            onclick: move |_| {
                                if let Some(target) = launch_target(app) {
                                    open_report(app, target, &project, relative.clone(), ReportSource::Project);
                                }
                            },
                            Svg { icon: Icon::External, size: 12 }
                            "Open"
                        }
                    }
                }
            }
        }
        Entry::Notice { text, error } => rsx! {
            div { class: if error { "notice-line error" } else { "notice-line" }, "{text}" }
        },
        Entry::Shell {
            command,
            result,
            sent,
            ..
        } => rsx! {
            ShellRun { command, result, sent }
        },
    }
}

/// How a tool call's status is named in classes and hints.
fn tool_state(status: ToolStatus) -> &'static str {
    match status {
        ToolStatus::Pending => "pending",
        ToolStatus::InProgress => "running",
        ToolStatus::Completed => "done",
        ToolStatus::Failed => "failed",
    }
}

/// Whether a `details` has been opened, and the handler for its `summary`
/// that notes it. What a closed one holds is not drawn until then: most are
/// never opened, and a thought or a subagent would otherwise be drawn again
/// with every chunk that streams into it, out of sight. Once opened it stays
/// drawn, so closing and opening it again keeps what it showed.
fn use_opened() -> (bool, EventHandler<MouseEvent>) {
    let mut opened = use_signal(|| false);
    let open = use_callback(move |_| {
        if !opened() {
            opened.set(true);
        }
    });
    (opened(), open)
}

/// What the agent thought, folded away.
#[component]
fn Thought(text: String) -> Element {
    let (opened, open) = use_opened();
    rsx! {
        details { class: "thought",
            summary { onclick: open,
                span { class: "chevron",
                    Svg { icon: Icon::Chevron, size: 12 }
                }
                "Thinking"
            }
            if opened {
                div { class: "body",
                    Markdown { source: text }
                }
            }
        }
    }
}

/// A tool call that changed files: how much, and the changes to review.
#[component]
fn ToolDiffs(
    pane: PaneId,
    title: String,
    kind: String,
    state: &'static str,
    diffs: Vec<FileDiff>,
) -> Element {
    let (opened, open) = use_opened();
    let (added, removed) = diffs
        .iter()
        .map(|d| review::stats(&review::hunks(d.old_text.as_deref(), &d.new_text)))
        .fold((0, 0), |(a, r), (da, dr)| (a + da, r + dr));
    rsx! {
        details { class: "tool-diffs",
            summary {
                class: "tool {state}",
                title: "{kind} · {state} · click to review",
                onclick: open,
                span { class: "tool-icon" }
                span { class: "verb", "{kind}" }
                span { class: "name", "{title}" }
                span { class: "diffstat",
                    span { class: "added", "+{added}" }
                    span { class: "removed", "−{removed}" }
                }
            }
            if opened {
                for (index, diff) in diffs.into_iter().enumerate() {
                    DiffView { key: "{index}", pane, diff }
                }
            }
        }
    }
}

/// A tool call that started a subagent, with what the subagent said and did
/// folded under it: subagents run side by side, and their output would
/// otherwise interleave with the agent's own. `call` is the tool call.
#[component]
fn Subagent(
    pane: PaneId,
    title: String,
    kind: String,
    state: &'static str,
    call: Rc<Entry>,
) -> Element {
    let (opened, open) = use_opened();
    let entries = match &*call {
        Entry::Tool { children, .. } => children.as_slice(),
        _ => &[],
    };
    let calls = entries
        .iter()
        .filter(|child| matches!(child, Entry::Tool { .. }))
        .count();
    let entries = use_shared(if opened { entries } else { &[] });
    rsx! {
        details { class: "subagent",
            summary {
                class: "tool {state}",
                title: "{kind} · {state}",
                onclick: open,
                span { class: "tool-icon" }
                span { class: "verb", "{kind}" }
                span { class: "name", "{title}" }
                span { class: "count",
                    if calls == 1 {
                        "1 tool call"
                    } else {
                        "{calls} tool calls"
                    }
                }
            }
            if opened {
                div { class: "body", {pages(pane, &entries)} }
            }
        }
    }
}

/// A command the user ran with `!`, and what it printed.
#[component]
fn ShellRun(command: String, result: Option<Result<CommandOutput, String>>, sent: bool) -> Element {
    let (outcome, failed) = match &result {
        None => ("running…".to_owned(), false),
        Some(Ok(output)) => (shell::outcome(output), output.exit_code != Some(0)),
        Some(Err(_)) => ("could not run".to_owned(), true),
    };
    rsx! {
        div { class: "shell-run",
            div { class: "shell-head",
                Svg { icon: Icon::Terminal, size: 12 }
                code { class: "command", "{command}" }
                span { class: if failed { "outcome failed" } else { "outcome" }, "{outcome}" }
            }
            match &result {
                Some(Ok(output)) if !output.output.is_empty() => rsx! {
                    pre { class: "shell-output",
                        if output.truncated {
                            span { class: "muted", "…\n" }
                        }
                        "{output.output}"
                    }
                },
                Some(Err(message)) => rsx! {
                    div { class: "shell-output error", "{message}" }
                },
                _ => rsx! {},
            }
            if !sent && matches!(result, Some(Ok(_))) {
                div { class: "shell-note", "Goes to the agent with your next message" }
            }
        }
    }
}

/// Lines of a diff shown before the rest is cut off.
const MAX_DIFF_LINES: usize = 400;

/// One file's change with its lines open to comments, which go to the
/// pane's next prompt.
#[component]
fn DiffView(pane: PaneId, diff: FileDiff) -> Element {
    let app = use_context::<AppSignals>();
    let Some(review) = use_review(app, Some(pane)) else {
        return rsx! {};
    };
    let path = shown_path(app, pane, &diff.path);
    let hunks = review::hunks(diff.old_text.as_deref(), &diff.new_text);
    let is_new = diff.old_text.is_none();

    rsx! {
        div { class: "diff",
            div { class: "diff-path",
                span { class: "name", "{path}" }
                if is_new {
                    span { class: "badge", "new" }
                }
            }
            DiffLines {
                path,
                hunks,
                review: Some(review),
                max_lines: MAX_DIFF_LINES,
                placeholder: "Comment for the agent; sent with your next message",
            }
        }
    }
}

/// `path` relative to the root of `pane`'s project when inside it.
fn shown_path(app: AppSignals, pane: PaneId, path: &Path) -> String {
    let root = app
        .layout
        .peek()
        .content(pane)
        .and_then(PaneContent::project)
        .and_then(|project| app.projects.peek().get(project).map(|p| p.root.clone()));
    root.and_then(|root| path.strip_prefix(root).ok().map(Path::to_owned))
        .unwrap_or_else(|| path.to_owned())
        .display()
        .to_string()
}

/// The project of agent `pane` and `path` relative to its root, when `path`
/// is a report or image inside it.
fn written_report(app: AppSignals, pane: PaneId, path: &Path) -> Option<(ProjectId, PathBuf)> {
    ReportKind::of(path)?;
    let project = app.layout.peek().content(pane)?.project()?.clone();
    let root = app.projects.peek().get(&project)?.root.clone();
    let relative = project_relative(&root, path)?;
    Some((project, relative))
}
