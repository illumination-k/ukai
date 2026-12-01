//! The pane of one schedule: its settings, edited as a draft, and its
//! recent runs.

use dioxus::prelude::*;
use ukai_core::{PaneContent, PaneId, ProjectId};
use ukai_domain::schedule::{self, Outcome, Run, ScheduleInfo, ScheduleSpec, Task, Trigger};
use ukai_gateway_client::schedules::{SchedulesEndpoint, SchedulesError};

use super::{
    PANE_EVERY, explain, local_now, local_offset, open_run_session, refresh, resolve, when,
    when_unix,
};
use crate::follow::{self, Workspace, poll};
use crate::icons::{Icon, Svg};
use crate::projects::AppSignals;
use crate::text_field::{TextField, use_text_field};

const PRESETS: [(&str, &str); 4] = [
    ("Hourly", "0 * * * *"),
    ("Daily 9:00", "0 9 * * *"),
    ("Weekdays 9:00", "0 9 * * 1-5"),
    ("Mondays 9:00", "0 9 * * 1"),
];

/// The local offset from UTC now, which a saved pattern is read at.
fn local_offset_minutes() -> i32 {
    i32::from(local_offset().whole_minutes())
}

fn new_spec() -> ScheduleSpec {
    ScheduleSpec {
        name: String::new(),
        cron: "0 9 * * 1-5".to_owned(),
        utc_offset_minutes: local_offset_minutes(),
        task: Task::Command {
            command: String::new(),
        },
        enabled: true,
    }
}

/// Whether the editor changed nothing: `enabled` has its own switch, and
/// the offset is taken afresh at each save.
fn same_edit(a: &ScheduleSpec, b: &ScheduleSpec) -> bool {
    a.name == b.name && a.cron.trim() == b.cron.trim() && a.task == b.task
}

/// What the gateway last said about the pane's schedule.
#[derive(Clone, PartialEq)]
enum Loaded {
    /// Not saved yet; nothing to read.
    New,
    Waiting,
    Found(Box<ScheduleInfo>, Vec<Run>),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Run,
    Stop,
    Delete,
}

/// One schedule's settings, edited as a draft and saved together, and its
/// recent runs. `schedule` is `None` for one not saved yet.
#[component]
pub fn ScheduleView(
    pane: PaneId,
    project: ProjectId,
    agent: String,
    schedule: Option<String>,
) -> Element {
    let app = use_context::<AppSignals>();
    let endpoint = use_memo({
        let agent = agent.clone();
        let project = project.clone();
        move || {
            let workspace = Workspace::of(&project, &agent, None);
            follow::endpoint(&app.configs.read(), &workspace, resolve)
        }
    });
    let mut loaded = use_signal(|| {
        if schedule.is_some() {
            Loaded::Waiting
        } else {
            Loaded::New
        }
    });
    let mut draft = use_signal(|| schedule.is_none().then(new_spec));
    let errors = use_signal(Vec::<String>::new);
    let busy = use_signal(|| false);
    let field = |of: fn(&ScheduleSpec) -> String| -> TextField {
        use_text_field(move || draft.read().as_ref().map(of).unwrap_or_default())
    };
    let name_field = field(|spec| spec.name.clone());
    // The command or the prompt, whichever is shown.
    let task_field = field(|spec| match &spec.task {
        Task::Command { command } => command.clone(),
        Task::Prompt { prompt } | Task::Heartbeat { prompt } => prompt.clone(),
    });
    let cron_field = field(|spec| spec.cron.clone());

    use_future({
        let schedule = schedule.clone();
        move || {
            let schedule = schedule.clone();
            async move {
                let Some(id) = schedule else {
                    return;
                };
                poll(app.schedule_revision, PANE_EVERY, move || {
                    let id = id.clone();
                    async move {
                        let result = match endpoint.peek().clone() {
                            Ok(endpoint) => read(&endpoint, &id).await,
                            Err(error) => Loaded::Failed(error),
                        };
                        if let Loaded::Found(info, _) = &result
                            && draft.peek().is_none()
                        {
                            draft.set(Some(info.schedule.spec.clone()));
                        }
                        if *loaded.peek() != result {
                            loaded.set(result);
                        }
                    }
                })
                .await;
            }
        }
    });

    let (info, runs) = match loaded() {
        Loaded::Waiting => {
            return rsx! {
                div { class: "pane-body placeholder",
                    p { class: "muted", "Reading the schedule from the gateway…" }
                }
            };
        }
        Loaded::Failed(error) => {
            return rsx! {
                div { class: "pane-body placeholder",
                    p { class: "muted", "{error}" }
                }
            };
        }
        Loaded::New => (None, Vec::new()),
        Loaded::Found(info, runs) => (Some(*info), runs),
    };
    let Some(current) = draft() else {
        return rsx! {};
    };
    let saved = info.as_ref().map(|info| info.schedule.spec.clone());
    let changed = saved
        .as_ref()
        .is_none_or(|saved| !same_edit(saved, &current));
    let problems: Vec<String> = schedule::problems(&current)
        .iter()
        .map(ToString::to_string)
        .collect();
    let now = local_now();
    let description = schedule::describe(&current.cron);
    let next = schedule::next_after(&current.cron, now)
        .ok()
        .map(|next| when(next, now));
    let running = info
        .as_ref()
        .and_then(|info| info.last_run.as_ref())
        .is_some_and(|run| run.outcome == Outcome::Running);
    let is_command = matches!(current.task, Task::Command { .. });
    let is_prompt = matches!(current.task, Task::Prompt { .. });
    let is_heartbeat = matches!(current.task, Task::Heartbeat { .. });
    let endpoint_error = endpoint.read().as_ref().err().cloned();

    // Send `spec` to the gateway: create the schedule, or change it.
    let save = {
        let schedule = schedule.clone();
        let project = project.clone();
        let agent = agent.clone();
        move |spec: ScheduleSpec| {
            // Copies, so this stays callable from every handler.
            let (mut busy, mut errors, mut draft, mut loaded) = (busy, errors, draft, loaded);
            let Ok(endpoint) = endpoint.peek().clone() else {
                return;
            };
            let schedule = schedule.clone();
            let project = project.clone();
            let agent = agent.clone();
            busy.set(true);
            spawn(async move {
                let result = match &schedule {
                    Some(id) => endpoint.update(id, &spec).await,
                    None => endpoint.create(&spec).await,
                };
                busy.set(false);
                match result {
                    Ok(info) if schedule.is_none() => {
                        // The pane now shows the saved schedule.
                        let mut layout = app.layout;
                        layout.write().set_content(
                            pane,
                            PaneContent::Schedule {
                                project,
                                agent,
                                schedule: Some(info.schedule.id),
                            },
                        );
                        refresh(app);
                    }
                    Ok(info) => {
                        errors.set(Vec::new());
                        draft.set(Some(info.schedule.spec.clone()));
                        let runs = match &*loaded.peek() {
                            Loaded::Found(_, runs) => runs.clone(),
                            _ => Vec::new(),
                        };
                        loaded.set(Loaded::Found(Box::new(info), runs));
                        refresh(app);
                    }
                    Err(error) => errors.set(explain(&error)),
                }
            });
        }
    };
    // Act on the saved schedule, then read it again.
    let act = {
        let schedule = schedule.clone();
        move |action: Action| {
            let (mut busy, mut errors) = (busy, errors);
            let (Some(id), Ok(endpoint)) = (schedule.clone(), endpoint.peek().clone()) else {
                return;
            };
            busy.set(true);
            spawn(async move {
                let result = match action {
                    Action::Run => endpoint.run(&id).await.map(drop),
                    Action::Stop => endpoint.stop(&id).await.map(drop),
                    Action::Delete => endpoint.delete(&id).await,
                };
                busy.set(false);
                match result {
                    Ok(()) => {
                        errors.set(Vec::new());
                        if action == Action::Delete {
                            let mut layout = app.layout;
                            layout.write().set_content(pane, PaneContent::Empty);
                        }
                        refresh(app);
                    }
                    Err(error) => errors.set(explain(&error)),
                }
            });
        }
    };
    let shown_problems: Vec<String> = problems
        .iter()
        .chain(errors.read().iter())
        .chain(endpoint_error.iter())
        .cloned()
        .collect();

    rsx! {
        div { class: "pane-body schedule",
            div { class: "schedule-panel",
                div { class: "schedule-head",
                    input {
                        class: "schedule-name",
                        id: name_field.id(),
                        onmounted: move |_| name_field.mounted(),
                        placeholder: "Name",
                        oninput: move |event| {
                            name_field.typed(&event.value());
                            if let Some(draft) = draft.write().as_mut() {
                                draft.name = event.value();
                            }
                        },
                    }
                    if let Some(saved) = saved.clone() {
                        label { class: "toggle", title: "Run on schedule",
                            input {
                                r#type: "checkbox",
                                checked: saved.enabled,
                                disabled: busy(),
                                onchange: {
                                    let save = save.clone();
                                    move |event: FormEvent| {
                                        let mut spec = saved.clone();
                                        spec.enabled = event.checked();
                                        save(spec);
                                    }
                                },
                            }
                            "Enabled"
                        }
                    }
                }
                p { class: "muted field-hint",
                    "Runs on the gateway as {agent}, so it keeps going while ukai is closed."
                }
                div { class: "field",
                    span { class: "field-label", "Run" }
                    div { class: "segmented",
                        button {
                            class: if is_command { "active" } else { "" },
                            onclick: move |_| {
                                if let Some(draft) = draft.write().as_mut()
                                    && !matches!(draft.task, Task::Command { .. })
                                {
                                    draft.task = Task::Command {
                                        command: String::new(),
                                    };
                                }
                            },
                            "Command"
                        }
                        button {
                            class: if is_prompt { "active" } else { "" },
                            onclick: move |_| {
                                if let Some(draft) = draft.write().as_mut() {
                                    // A heartbeat's prompt stays; a command is not one.
                                    match std::mem::replace(
                                        &mut draft.task,
                                        Task::Prompt {
                                            prompt: String::new(),
                                        },
                                    ) {
                                        Task::Prompt { prompt } | Task::Heartbeat { prompt } => {
                                            draft.task = Task::Prompt { prompt };
                                        }
                                        Task::Command { .. } => {}
                                    }
                                }
                            },
                            "Prompt"
                        }
                        button {
                            class: if is_heartbeat { "active" } else { "" },
                            title: "A prompt to the agent's standing session, such as a secretary's conversation with you",
                            onclick: move |_| {
                                if let Some(draft) = draft.write().as_mut() {
                                    match std::mem::replace(
                                        &mut draft.task,
                                        Task::Heartbeat {
                                            prompt: String::new(),
                                        },
                                    ) {
                                        Task::Prompt { prompt } | Task::Heartbeat { prompt } => {
                                            draft.task = Task::Heartbeat { prompt };
                                        }
                                        Task::Command { .. } => {}
                                    }
                                }
                            },
                            "Heartbeat"
                        }
                    }
                }
                match current.task.clone() {
                    Task::Command { .. } => rsx! {
                        div { class: "field",
                            span { class: "field-label", "Command" }
                            textarea {
                                class: "mono",
                                rows: 4,
                                spellcheck: false,
                                placeholder: "mise run ci",
                                id: task_field.id(),
                                onmounted: move |_| task_field.mounted(),
                                oninput: move |event| {
                                    task_field.typed(&event.value());
                                    if let Some(draft) = draft.write().as_mut() {
                                        draft.task = Task::Command {
                                            command: event.value(),
                                        };
                                    }
                                },
                            }
                            span { class: "muted field-hint",
                                "Runs with sh -c in the agent's checkout, in a pod of this schedule's own. Its output is kept with the run."
                            }
                        }
                    },
                    Task::Prompt { .. } => rsx! {
                        div { class: "field",
                            span { class: "field-label", "Prompt" }
                            textarea {
                                rows: 5,
                                placeholder: "Look at the new issues and label them",
                                id: task_field.id(),
                                onmounted: move |_| task_field.mounted(),
                                oninput: move |event| {
                                    task_field.typed(&event.value());
                                    if let Some(draft) = draft.write().as_mut() {
                                        draft.task = Task::Prompt {
                                            prompt: event.value(),
                                        };
                                    }
                                },
                            }
                            span { class: "muted field-hint",
                                "One turn in a session of its own. A permission request waits until you open the session and answer it."
                            }
                        }
                    },
                    Task::Heartbeat { .. } => rsx! {
                        div { class: "field",
                            span { class: "field-label", "Heartbeat prompt" }
                            textarea {
                                rows: 5,
                                placeholder: "Look at the agents. Tell me what waits for me or has finished.",
                                id: task_field.id(),
                                onmounted: move |_| task_field.mounted(),
                                oninput: move |event| {
                                    task_field.typed(&event.value());
                                    if let Some(draft) = draft.write().as_mut() {
                                        draft.task = Task::Heartbeat {
                                            prompt: event.value(),
                                        };
                                    }
                                },
                            }
                            span { class: "muted field-hint",
                                "One turn in the agent's standing session: the one prompted last, so a secretary wakes in its conversation with you. Skipped while that session's turn is running; with no session, one is started. The agent answers HEARTBEAT_OK when it has nothing to tell."
                            }
                        }
                    },
                }
                div { class: "field",
                    span { class: "field-label", "When" }
                    div { class: "cron-row",
                        input {
                            class: "mono cron",
                            id: cron_field.id(),
                            onmounted: move |_| cron_field.mounted(),
                            spellcheck: false,
                            placeholder: "0 9 * * 1-5",
                            oninput: move |event| {
                                cron_field.typed(&event.value());
                                if let Some(draft) = draft.write().as_mut() {
                                    draft.cron = event.value();
                                }
                            },
                        }
                        div { class: "segmented",
                            for (label, pattern) in PRESETS {
                                button {
                                    key: "{pattern}",
                                    class: if current.cron.trim() == pattern { "active" } else { "" },
                                    onclick: move |_| {
                                        if let Some(draft) = draft.write().as_mut() {
                                            draft.cron = pattern.to_owned();
                                        }
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                    span { class: "muted field-hint",
                        match (&description, &next) {
                            (Some(description), Some(next)) => {
                                format!("{} Next: {next}.", sentence(description))
                            }
                            (Some(description), None) => sentence(description),
                            _ => {
                                "minute hour day-of-month month day-of-week, or @hourly, @daily, @weekly"
                                    .to_owned()
                            }
                        }
                    }
                }
                if !shown_problems.is_empty() {
                    ul { class: "problems",
                        for problem in shown_problems {
                            li { key: "{problem}", "{problem}" }
                        }
                    }
                }
                div { class: "schedule-actions",
                    button {
                        disabled: !changed || !problems.is_empty() || busy(),
                        onclick: {
                            let save = save.clone();
                            move |_| {
                                if let Some(mut spec) = draft.peek().clone() {
                                    spec.utc_offset_minutes = local_offset_minutes();
                                    save(spec);
                                }
                            }
                        },
                        if schedule.is_some() {
                            "Save"
                        } else {
                            "Create"
                        }
                    }
                    if let (true, Some(saved)) = (changed, saved.clone()) {
                        button {
                            class: "outline",
                            onclick: move |_| draft.set(Some(saved.clone())),
                            "Revert"
                        }
                    }
                    if schedule.is_some() {
                        if running {
                            button {
                                class: "outline",
                                disabled: busy(),
                                onclick: {
                                    let act = act.clone();
                                    move |_| act(Action::Stop)
                                },
                                Svg { icon: Icon::Stop }
                                "Stop"
                            }
                        } else {
                            button {
                                class: "outline",
                                title: if changed { "Save first" } else { "Run once now" },
                                disabled: changed || busy(),
                                onclick: {
                                    let act = act.clone();
                                    move |_| act(Action::Run)
                                },
                                "Run now"
                            }
                        }
                        span { class: "spacer" }
                        button {
                            class: "outline danger",
                            disabled: busy(),
                            onclick: {
                                let act = act.clone();
                                move |_| act(Action::Delete)
                            },
                            "Delete"
                        }
                    }
                }
            }
            if let Some(info) = info {
                div { class: "schedule-panel",
                    span { class: "section-label", "Runs" }
                    if runs.is_empty() {
                        p { class: "muted hint", "No runs yet." }
                    }
                    for (index, run) in runs.into_iter().enumerate() {
                        RunRow {
                            key: "{run.started}-{index}",
                            project: project.clone(),
                            info: info.clone(),
                            run,
                            open: index == 0,
                        }
                    }
                }
            }
        }
    }
}

/// The schedule `id` and its runs, newest first.
async fn read(endpoint: &SchedulesEndpoint, id: &str) -> Loaded {
    let info = match endpoint.get(id).await {
        Ok(info) => info,
        Err(SchedulesError::NotFound) => {
            return Loaded::Failed("This schedule was deleted.".to_owned());
        }
        Err(error) => return Loaded::Failed(error.to_string()),
    };
    match endpoint.runs(id).await {
        Ok(runs) => Loaded::Found(Box::new(info), runs),
        Err(error) => Loaded::Failed(error.to_string()),
    }
}

#[component]
fn RunRow(project: ProjectId, info: ScheduleInfo, run: Run, open: bool) -> Element {
    let app = use_context::<AppSignals>();
    let now = local_now();
    let (state, outcome) = match &run.outcome {
        Outcome::Running => ("busy", "Running".to_owned()),
        Outcome::Succeeded => ("ready", "Succeeded".to_owned()),
        Outcome::Failed { message } => ("closed", format!("Failed: {message}")),
        Outcome::Stopped => ("idle", "Stopped".to_owned()),
        Outcome::Interrupted => ("idle", "Interrupted (the gateway restarted)".to_owned()),
    };
    let heartbeat = matches!(info.schedule.spec.task, Task::Heartbeat { .. });
    let started = when_unix(run.started, now);
    let took = run
        .finished
        .map(|finished| duration(finished - run.started))
        .unwrap_or_default();
    let trigger = match run.trigger {
        Trigger::Schedule => "",
        Trigger::Manual => " · manual",
    };
    let output = if run.output.trim().is_empty() {
        None
    } else if run.truncated {
        Some(format!("…\n{}", run.output))
    } else {
        Some(run.output.clone())
    };

    rsx! {
        details { class: "run", open,
            summary {
                span { class: "dot {state}" }
                span { class: "run-time", "{started}{trigger}" }
                span { class: "run-outcome", "{outcome}" }
                span { class: "spacer" }
                span { class: "muted", "{took}" }
            }
            if let Some(output) = output {
                pre { class: "run-output", "{output}" }
            } else if run.outcome != Outcome::Running {
                p { class: "muted hint", "No output." }
            }
            // A heartbeat's session is the agent's standing one, in a workspace
            // of the user's, not of the schedule: there is none to open here.
            if let Some(session) = run.session.clone().filter(|_| !heartbeat) {
                button {
                    class: "outline small",
                    onclick: move |_| open_run_session(app, &project, &info, &session),
                    "Open session in a pane"
                }
            }
        }
    }
}

fn duration(seconds: i64) -> String {
    match seconds {
        ..60 => format!("{}s", seconds.max(0)),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}

/// `text` ending in exactly one full stop.
fn sentence(text: &str) -> String {
    format!("{}.", text.trim_end().trim_end_matches('.'))
}
