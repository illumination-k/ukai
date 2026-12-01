//! The pane of one note: read as Markdown, reviewed against the approved
//! revision, or edited as a draft.

use dioxus::prelude::*;
use ukai_core::review::{self, LineKind};
use ukai_core::{PaneContent, PaneId, ProjectId};
use ukai_domain::knowledge::{self, Note, NoteSpec, NoteWrite, Revision};
use ukai_gateway_client::knowledge::KnowledgeError;

use super::{
    PANE_EVERY, editor_label, explain, provenance_label, refresh, resolve, sources_label,
    tags_label,
};
use crate::follow::{self, Workspace, poll};
use crate::markdown::Markdown;
use crate::projects::AppSignals;
use crate::report_pane::open_external;
use crate::schedules::{local_now, when_unix};
use crate::text_field::{TextField, use_text_field};

/// What changed in a note's body since the approved revision: every line
/// added when nothing was approved yet.
#[component]
fn NoteDiff(old: Option<String>, new: String) -> Element {
    let hunks = review::hunks(old.as_deref(), &new);
    rsx! {
        div { class: "diff",
            if hunks.is_empty() {
                div { class: "diff-gap", "The body is unchanged." }
            }
            for (h, hunk) in hunks.into_iter().enumerate() {
                if h > 0 {
                    div { key: "gap-{h}", class: "diff-gap", "⋯" }
                }
                for (i, line) in hunk.into_iter().enumerate() {
                    {
                        let (class, marker) = match line.kind {
                            LineKind::Added => ("diff-line added", "+"),
                            LineKind::Removed => ("diff-line removed", "-"),
                            LineKind::Context => ("diff-line", " "),
                        };
                        let old = line.old.map(|n| n.to_string()).unwrap_or_default();
                        let new = line.new.map(|n| n.to_string()).unwrap_or_default();
                        rsx! {
                            div { key: "{h}-{i}", class: "{class}",
                                span { class: "ln", "{old}" }
                                span { class: "ln", "{new}" }
                                span { class: "code", "{marker}{line.text}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One revision in a note's history, with its text on demand.
#[component]
fn RevisionRow(
    revision: Revision,
    current: u64,
    busy: bool,
    on_restore: EventHandler<NoteSpec>,
) -> Element {
    let now = local_now();
    let when = when_unix(revision.updated, now);
    let by = editor_label(revision.updated_by);
    let what = if revision.deleted {
        "deleted"
    } else {
        "written"
    };
    let from = provenance_label(&revision.provenance);
    rsx! {
        details { class: "run",
            summary {
                span { class: "run-time", "#{revision.revision}" }
                span { class: "run-outcome", "{what} {when} by {by} {from}" }
            }
            div { class: "revision-body",
                p { class: "muted", "{revision.spec.description}" }
                Markdown { source: revision.spec.body.clone() }
                if !revision.deleted && revision.revision != current {
                    button {
                        class: "outline small",
                        disabled: busy,
                        onclick: {
                            let spec = revision.spec.clone();
                            move |_| on_restore.call(spec.clone())
                        },
                        "Restore this revision"
                    }
                }
            }
        }
    }
}

/// What the gateway last said about the pane's note.
#[derive(Clone, PartialEq)]
enum Loaded {
    /// Not saved yet; nothing to read.
    New,
    Waiting,
    Found(Box<Note>),
    Failed(String),
}

/// What is being written: the name only for a note not saved yet, since a
/// saved note is found by it.
#[derive(Clone, PartialEq)]
struct Draft {
    name: String,
    spec: NoteSpec,
    /// The revision being edited, 0 for a new note: the gateway refuses
    /// the save if the note has moved on since.
    base: u64,
    /// The tags as typed; `spec.tags` is what they parse to.
    tags: String,
    /// The sources as typed, one per line; `spec.sources` likewise.
    sources: String,
}

impl Draft {
    fn of(name: String, spec: NoteSpec, base: u64) -> Self {
        let tags = spec.tags.join(", ");
        let sources = spec.sources.join("\n");
        Self {
            name,
            spec,
            base,
            tags,
            sources,
        }
    }
}

/// Where a note says it comes from, outside the repositories: links the
/// system browser opens, shown whole so that what is read is where it leads.
#[component]
fn Sources(sources: Vec<String>) -> Element {
    rsx! {
        if !sources.is_empty() {
            div { class: "note-sources",
                span { class: "muted", "Sources" }
                for source in sources {
                    a {
                        key: "{source}",
                        class: "link mono",
                        title: "Open in the browser",
                        onclick: {
                            let source = source.clone();
                            move |event: MouseEvent| {
                                event.prevent_default();
                                open_external(&source);
                            }
                        },
                        "{source}"
                    }
                }
            }
        }
    }
}

/// A note's tags, and whether it is on demand, as badges.
#[component]
fn Tags(tags: Vec<String>, on_demand: bool) -> Element {
    rsx! {
        if !tags.is_empty() || on_demand {
            div { class: "note-tags",
                for tag in tags {
                    span { key: "{tag}", class: "badge", "{tag}" }
                }
                if on_demand {
                    span {
                        class: "muted",
                        title: "Sessions are told how many notes there are per tag, and read this one when their task calls for it",
                        "on demand"
                    }
                }
            }
        }
    }
}

/// One note, read as Markdown, or edited as a draft and saved whole.
/// `note` is `None` for one not saved yet.
#[component]
pub fn NoteView(pane: PaneId, project: ProjectId, agent: String, note: Option<String>) -> Element {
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
        if note.is_some() {
            Loaded::Waiting
        } else {
            Loaded::New
        }
    });
    let mut draft = use_signal(|| {
        note.is_none().then(|| {
            Draft::of(
                String::new(),
                NoteSpec {
                    description: String::new(),
                    body: String::new(),
                    tags: Vec::new(),
                    on_demand: false,
                    sources: Vec::new(),
                },
                0,
            )
        })
    });
    // Tell `open_note` whether this pane holds a draft.
    use_effect(move || {
        let drafting = draft.read().is_some();
        let mut editing = app.editing_notes;
        if editing.peek().contains(&pane) != drafting {
            if drafting {
                editing.write().insert(pane);
            } else {
                editing.write().remove(&pane);
            }
        }
    });
    use_drop(move || {
        let mut editing = app.editing_notes;
        editing.write().remove(&pane);
    });
    // The note's history, once asked for.
    let mut history = use_signal(|| None::<Result<Vec<Revision>, String>>);
    let mut errors = use_signal(Vec::<String>::new);
    let mut busy = use_signal(|| false);
    let field = |of: fn(&Draft) -> String| -> TextField {
        use_text_field(move || draft.read().as_ref().map(of).unwrap_or_default())
    };
    let name_field = field(|draft| draft.name.clone());
    let description_field = field(|draft| draft.spec.description.clone());
    let tags_field = field(|draft| draft.tags.clone());
    let sources_field = field(|draft| draft.sources.clone());
    let body_field = field(|draft| draft.spec.body.clone());

    use_future({
        let note = note.clone();
        move || {
            let note = note.clone();
            async move {
                let Some(name) = note else {
                    return;
                };
                poll(app.knowledge_revision, PANE_EVERY, move || {
                    let name = name.clone();
                    async move {
                        let result = match endpoint.peek().clone() {
                            Ok(endpoint) => match endpoint.get(&name).await {
                                Ok(note) => Loaded::Found(Box::new(note)),
                                Err(KnowledgeError::NotFound) => {
                                    Loaded::Failed("This note was deleted.".to_owned())
                                }
                                Err(error) => Loaded::Failed(error.to_string()),
                            },
                            Err(error) => Loaded::Failed(error),
                        };
                        if *loaded.peek() != result {
                            loaded.set(result);
                        }
                    }
                })
                .await;
            }
        }
    });

    let saved = match loaded() {
        Loaded::Waiting => {
            return rsx! {
                div { class: "pane-body placeholder",
                    p { class: "muted", "Reading the note from the gateway…" }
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
        Loaded::New => None,
        Loaded::Found(note) => Some(*note),
    };
    let endpoint_error = endpoint.read().as_ref().err().cloned();

    let save = {
        let project = project.clone();
        let agent = agent.clone();
        move |draft_now: Draft| {
            // Copies, so this stays callable from every handler.
            let (mut busy, mut errors, mut draft, mut loaded) = (busy, errors, draft, loaded);
            let Ok(endpoint) = endpoint.peek().clone() else {
                return;
            };
            let is_new = matches!(*loaded.peek(), Loaded::New);
            let project = project.clone();
            let agent = agent.clone();
            busy.set(true);
            spawn(async move {
                let write = NoteWrite {
                    spec: draft_now.spec,
                    base_revision: draft_now.base,
                    commit: None,
                };
                let result = endpoint.put(&draft_now.name, &write).await;
                busy.set(false);
                match result {
                    Ok(note) if is_new => {
                        // The pane now shows the saved note.
                        let mut layout = app.layout;
                        layout.write().set_content(
                            pane,
                            PaneContent::Note {
                                project,
                                agent,
                                note: Some(note.name),
                            },
                        );
                        refresh(app);
                    }
                    Ok(note) => {
                        errors.set(Vec::new());
                        draft.set(None);
                        loaded.set(Loaded::Found(Box::new(note)));
                        history.set(None);
                        refresh(app);
                    }
                    Err(error) => {
                        // Read the note as it is now, so the pane offers to
                        // replace it.
                        if matches!(error, KnowledgeError::Conflict(_)) {
                            refresh(app);
                        }
                        errors.set(explain(&error));
                    }
                }
            });
        }
    };
    let delete = {
        let note = note.clone();
        move |_| {
            let (Some(name), Ok(endpoint)) = (note.clone(), endpoint.peek().clone()) else {
                return;
            };
            let Loaded::Found(current) = &*loaded.peek() else {
                return;
            };
            let revision = current.revision;
            busy.set(true);
            spawn(async move {
                let result = endpoint.delete(&name, revision).await;
                busy.set(false);
                match result {
                    Ok(()) => {
                        let mut layout = app.layout;
                        layout.write().set_content(pane, PaneContent::Empty);
                        refresh(app);
                    }
                    Err(error) => errors.set(explain(&error)),
                }
            });
        }
    };

    let shown_errors: Vec<String> = errors.read().clone();
    let Some(current) = draft() else {
        // Reading.
        let Some(saved) = saved else {
            return rsx! {};
        };
        let now = local_now();
        let updated = when_unix(saved.updated, now);
        let by = editor_label(saved.updated_by);
        let from = provenance_label(&saved.provenance);
        let review = saved.awaits_review().then(|| {
            let (old, old_description, old_tags, old_sources) = saved
                .approved
                .as_ref()
                .map(|a| {
                    (
                        Some(a.spec.body.clone()),
                        Some(a.spec.description.clone()),
                        (a.spec.tags.clone(), a.spec.on_demand),
                        a.spec.sources.clone(),
                    )
                })
                .unwrap_or((
                    None,
                    None,
                    (saved.spec.tags.clone(), saved.spec.on_demand),
                    saved.spec.sources.clone(),
                ));
            (saved.revision, old, old_description, old_tags, old_sources)
        });
        let approve = {
            let name = saved.name.clone();
            let revision = saved.revision;
            move |_| {
                let Ok(endpoint) = endpoint.peek().clone() else {
                    return;
                };
                let name = name.clone();
                busy.set(true);
                spawn(async move {
                    let result = endpoint.approve(&name, revision).await;
                    busy.set(false);
                    match result {
                        Ok(note) => {
                            errors.set(Vec::new());
                            loaded.set(Loaded::Found(Box::new(note)));
                            refresh(app);
                        }
                        Err(error) => {
                            refresh(app);
                            errors.set(explain(&error));
                        }
                    }
                });
            }
        };
        let reject = {
            let name = saved.name.clone();
            let revision = saved.revision;
            move |_| {
                let Ok(endpoint) = endpoint.peek().clone() else {
                    return;
                };
                let name = name.clone();
                busy.set(true);
                spawn(async move {
                    let result = endpoint.reject(&name, revision).await;
                    busy.set(false);
                    match result {
                        Ok(Some(note)) => {
                            errors.set(Vec::new());
                            loaded.set(Loaded::Found(Box::new(note)));
                            history.set(None);
                            refresh(app);
                        }
                        Ok(None) => {
                            let mut layout = app.layout;
                            layout.write().set_content(pane, PaneContent::Empty);
                            refresh(app);
                        }
                        Err(error) => {
                            refresh(app);
                            errors.set(explain(&error));
                        }
                    }
                });
            }
        };
        let show_history = {
            let name = saved.name.clone();
            move |_| {
                let Ok(endpoint) = endpoint.peek().clone() else {
                    return;
                };
                let name = name.clone();
                history.set(Some(Ok(Vec::new())));
                spawn(async move {
                    let result = endpoint
                        .revisions(&name)
                        .await
                        .map_err(|error| error.to_string());
                    history.set(Some(result));
                });
            }
        };
        return rsx! {
            div { class: "pane-body schedule note",
                div { class: "schedule-panel",
                    div { class: "note-head",
                        div { class: "note-title",
                            h2 { "{saved.name}" }
                            p { class: "muted", "{saved.spec.description}" }
                            Tags {
                                tags: saved.spec.tags.clone(),
                                on_demand: saved.spec.on_demand,
                            }
                            Sources { sources: saved.spec.sources.clone() }
                        }
                        div { class: "note-head-actions",
                            button {
                                class: "outline",
                                onclick: {
                                    let saved = saved.clone();
                                    move |_| {
                                        errors.set(Vec::new());
                                        draft
                                            .set(
                                                Some(
                                                    Draft::of(saved.name.clone(), saved.spec.clone(), saved.revision),
                                                ),
                                            );
                                    }
                                },
                                "Edit"
                            }
                            button {
                                class: "outline danger",
                                disabled: busy(),
                                title: "Delete the note; its history is kept",
                                onclick: delete,
                                "Delete"
                            }
                        }
                    }
                    p { class: "muted field-hint",
                        "Kept on the gateway, outside the repositories, for the agents sharing {agent}'s notes. Revision {saved.revision}, {updated} by {by} {from}."
                    }
                    if !shown_errors.is_empty() {
                        ul { class: "problems",
                            for problem in shown_errors {
                                li { key: "{problem}", "{problem}" }
                            }
                        }
                    }
                    if let Some((revision, old, old_description, old_tags, old_sources)) = review {
                        div { class: "review",
                            p {
                                if old.is_some() {
                                    "Revision {revision} by {by} awaits your review. Agents are shown the approved revision until you approve this one."
                                } else {
                                    "This note awaits your review. Agents are not shown it until you approve it; they can still list and read it, marked as not reviewed."
                                }
                            }
                            if let Some(old_description) = old_description.filter(|d| *d != saved.spec.description) {
                                p { class: "muted", "Description was: {old_description}" }
                            }
                            NoteDiff {
                                old: old.clone(),
                                new: saved.spec.body.clone(),
                            }
                            if old_tags != (saved.spec.tags.clone(), saved.spec.on_demand) {
                                p { class: "muted",
                                    "Tags were: {tags_label(&old_tags.0, old_tags.1)}"
                                }
                            }
                            if old_sources != saved.spec.sources {
                                p { class: "muted", "Sources were: {sources_label(&old_sources)}" }
                            }
                            div { class: "schedule-actions",
                                button { disabled: busy(), onclick: approve,
                                    "Approve revision {revision}"
                                }
                                button {
                                    class: "outline danger",
                                    disabled: busy(),
                                    title: if old.is_some() { "Write the approved revision back; this one stays in the history" } else { "Delete the note; it stays in the history" },
                                    onclick: reject,
                                    if old.is_some() {
                                        "Reject: back to the approved revision"
                                    } else {
                                        "Reject: delete it"
                                    }
                                }
                            }
                        }
                    }
                    Markdown { source: saved.spec.body.clone() }
                }
                div { class: "schedule-panel",
                    match history() {
                        None => rsx! {
                            button { class: "outline small", onclick: show_history, "Show history" }
                        },
                        Some(Err(error)) => rsx! {
                            p { class: "muted hint", "Cannot read the history: {error}" }
                        },
                        Some(Ok(revisions)) => rsx! {
                            span { class: "section-label", "History" }
                            for revision in revisions {
                                RevisionRow {
                                    key: "{revision.revision}",
                                    current: saved.revision,
                                    busy: busy(),
                                    revision: revision.clone(),
                                    on_restore: {
                                        let save = save.clone();
                                        let name = saved.name.clone();
                                        let base = saved.revision;
                                        move |spec: NoteSpec| save(Draft::of(name.clone(), spec, base))
                                    },
                                }
                            }
                        },
                    }
                }
            }
        };
    };

    let problems: Vec<String> = knowledge::problems(&current.name, &current.spec)
        .iter()
        .map(ToString::to_string)
        .collect();
    let changed = saved
        .as_ref()
        .is_none_or(|saved| saved.spec != current.spec);
    // The revision the note moved on to while it was being edited.
    let moved = saved
        .as_ref()
        .map(|saved| saved.revision)
        .filter(|revision| current.base != 0 && *revision != current.base);
    let shown_problems: Vec<String> = problems
        .iter()
        .chain(errors.read().iter())
        .chain(endpoint_error.iter())
        .cloned()
        .collect();
    let is_new = note.is_none();

    rsx! {
        div { class: "pane-body schedule note",
            div { class: "schedule-panel",
                if is_new {
                    div { class: "field",
                        span { class: "field-label", "Name" }
                        input {
                            class: "mono",
                            id: name_field.id(),
                            onmounted: move |_| name_field.mounted(),
                            spellcheck: false,
                            placeholder: "release-process",
                            oninput: move |event| {
                                name_field.typed(&event.value());
                                if let Some(draft) = draft.write().as_mut() {
                                    draft.name = event.value();
                                }
                            },
                        }
                    }
                } else {
                    h2 { class: "note-name", "{current.name}" }
                }
                div { class: "field",
                    span { class: "field-label", "Description" }
                    input {
                        id: description_field.id(),
                        onmounted: move |_| description_field.mounted(),
                        placeholder: "One line: what this note is about",
                        oninput: move |event| {
                            description_field.typed(&event.value());
                            if let Some(draft) = draft.write().as_mut() {
                                draft.spec.description = event.value();
                            }
                        },
                    }
                    span { class: "muted field-hint",
                        "Agents see every note's name and description, and read the note when it bears on their task."
                    }
                }
                div { class: "field",
                    span { class: "field-label", "Tags" }
                    input {
                        class: "mono",
                        id: tags_field.id(),
                        onmounted: move |_| tags_field.mounted(),
                        spellcheck: false,
                        placeholder: "research, build",
                        oninput: move |event| {
                            tags_field.typed(&event.value());
                            if let Some(draft) = draft.write().as_mut() {
                                draft.spec.tags = knowledge::parse_tags(&event.value());
                                draft.tags = event.value();
                            }
                        },
                    }
                    label { class: "toggle",
                        input {
                            r#type: "checkbox",
                            checked: current.spec.on_demand,
                            onchange: move |event: FormEvent| {
                                if let Some(draft) = draft.write().as_mut() {
                                    draft.spec.on_demand = event.checked();
                                }
                            },
                        }
                        "On demand: agents are only told how many notes there are per tag, and look this one up when their task calls for it"
                    }
                }
                div { class: "field",
                    span { class: "field-label", "Sources" }
                    textarea {
                        class: "mono",
                        rows: 2,
                        id: sources_field.id(),
                        onmounted: move |_| sources_field.mounted(),
                        spellcheck: false,
                        placeholder: "https://arxiv.org/abs/2401.01234",
                        oninput: move |event| {
                            sources_field.typed(&event.value());
                            if let Some(draft) = draft.write().as_mut() {
                                draft.spec.sources = knowledge::parse_sources(&event.value());
                                draft.sources = event.value();
                            }
                        },
                    }
                    span { class: "muted field-hint",
                        "One URL per line: what the note takes from outside the repositories, for whoever reviews it to check."
                    }
                }
                div { class: "field",
                    span { class: "field-label", "Note" }
                    textarea {
                        class: "mono",
                        rows: 18,
                        placeholder: "Markdown",
                        id: body_field.id(),
                        onmounted: move |_| body_field.mounted(),
                        oninput: move |event| {
                            body_field.typed(&event.value());
                            if let Some(draft) = draft.write().as_mut() {
                                draft.spec.body = event.value();
                            }
                        },
                    }
                }
                if let Some(revision) = moved {
                    div { class: "problems",
                        p {
                            "This note changed on the gateway (now revision {revision}) since you started editing, so saving is refused. Compare it in another pane, or replace that revision with yours."
                        }
                        button {
                            class: "outline small",
                            onclick: move |_| {
                                if let Some(draft) = draft.write().as_mut() {
                                    draft.base = revision;
                                }
                                errors.set(Vec::new());
                            },
                            "Replace revision {revision} with mine"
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
                                if let Some(current) = draft.peek().clone() {
                                    save(current);
                                }
                            }
                        },
                        if is_new {
                            "Create"
                        } else {
                            "Save"
                        }
                    }
                    if !is_new {
                        button {
                            class: "outline",
                            onclick: move |_| {
                                errors.set(Vec::new());
                                draft.set(None);
                            },
                            "Cancel"
                        }
                        span { class: "spacer" }
                        button {
                            class: "outline danger",
                            disabled: busy(),
                            onclick: delete,
                            "Delete"
                        }
                    }
                }
            }
        }
    }
}
