//! The review tools: the agent's review of its own changes, kept in a file
//! the app's diff pane reads.

use std::path::Path;

use serde_json::{Value, json};
use ukai_domain::annotation;
use ukai_domain::review::{Author, Priority, Review};

use super::{READ_REVIEW, REPLY_ANNOTATION, REVIEW_DIFF};

pub(super) fn review_tools() -> [Value; 3] {
    [
        json!({
            "name": REVIEW_DIFF,
            "description": "Review your changes for the user, who reads them in ukai's diff pane: a summary of the change as a whole, and annotations on the lines they should look at. Replaces your previous annotations, except those the user replied to.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "summary": {
                        "type": "string",
                        "description": "What changed and why, in a few lines of Markdown. Leave it out to keep the last one."
                    },
                    "annotations": {
                        "type": "array",
                        "maxItems": annotation::ANNOTATIONS_MAX,
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "description": "The file, relative to the checkout's root." },
                                "line": { "type": "integer", "minimum": 1, "description": "The line, as the file is now. Leave it out for the file as a whole." },
                                "end_line": { "type": "integer", "minimum": 1, "description": "The last line of a range starting at `line`." },
                                "priority": { "type": "string", "enum": ["p0", "p1", "p2", "p3"], "description": "How pressing it is; leave it out for a plain remark." },
                                "tags": { "type": "array", "items": { "type": "string" }, "maxItems": annotation::TAGS_MAX },
                                "body": { "type": "string", "description": "Markdown: what the user should know or decide here." }
                            },
                            "required": ["path", "body"]
                        }
                    }
                },
                "required": ["annotations"]
            },
            "annotations": { "destructiveHint": false, "idempotentHint": false }
        }),
        json!({
            "name": REPLY_ANNOTATION,
            "description": "Answer the user in the thread of one of your annotations, and resolve it once it is dealt with, or reopen it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The annotation, like `a3`." },
                    "body": { "type": "string", "description": "Your reply, in Markdown." },
                    "resolved": { "type": "boolean", "description": "Resolve the annotation, or reopen it with false." }
                },
                "required": ["id"]
            },
            "annotations": { "destructiveHint": false, "idempotentHint": false }
        }),
        json!({
            "name": READ_REVIEW,
            "description": "Read your review of the changes as it is now, with the user's replies and what they resolved.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        }),
    ]
}

/// What the agent is told about reviewing its changes, with the priorities
/// and tags of the checkout's `[review]`.
pub fn review_instructions(root: &Path) -> String {
    let rules = ukai_config::load_layered(None, root)
        .map(|config| config.review)
        .unwrap_or_default();
    format!(
        "\n\nReviewing your changes: the user reviews what changed in this checkout in ukai's \
         diff pane (`git diff` from where the branch left the default branch, untracked files \
         included), next to this conversation. When a turn of yours changed files, end it by \
         calling `{REVIEW_DIFF}` with a short summary of the change as a whole and annotations \
         on the lines the user should look at: risks, decisions they should know of or make, \
         open questions, what is not tested. Leave out what the diff already makes obvious; a \
         few annotations that matter beat many. Each call replaces your earlier annotations, \
         except those the user replied to. Lines are those of the file as it is now; leave \
         `line` out for a file as a whole.\n\
         When the user's message has a comment `on your annotation aN`, answer it in that \
         annotation's thread with `{REPLY_ANNOTATION}` as well as in the conversation, and \
         resolve the annotation once it is dealt with. `{READ_REVIEW}` shows the review as it \
         is now.\n{}",
        annotation::rules_text(&rules)
    )
}

/// The outcome of a review tool, the review being kept in `file`.
pub(super) fn call_review(
    root: &Path,
    file: &Path,
    tool: &str,
    arguments: &Value,
) -> Result<String, String> {
    match tool {
        REVIEW_DIFF => review_diff(root, file, arguments),
        REPLY_ANNOTATION => reply_annotation(file, arguments),
        _ => Ok(match crate::review::load(file) {
            Some(review) => show_review(&review),
            None => "You have not reviewed your changes yet.".to_owned(),
        }),
    }
}

fn review_diff(root: &Path, file: &Path, arguments: &Value) -> Result<String, String> {
    let mut problems = Vec::new();
    let summary = match arguments.get("summary") {
        None | Some(Value::Null) => None,
        Some(Value::String(summary)) => Some(summary.clone()),
        Some(_) => {
            problems.push("`summary` is text".to_owned());
            None
        }
    };
    let items = match arguments.get("annotations") {
        Some(Value::Array(items)) => items.as_slice(),
        _ => {
            problems.push("`annotations` is a list, maybe empty".to_owned());
            &[]
        }
    };
    let mut drafts = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let (draft, unread) = draft(item);
        problems.extend(
            unread
                .iter()
                .map(|why| format!("annotations[{index}]: {why}")),
        );
        drafts.push(draft);
    }
    let rules = ukai_config::load_layered(None, root)
        .map(|config| config.review)
        .unwrap_or_default();
    problems.extend(
        annotation::problems(summary.as_deref(), &drafts, &rules)
            .iter()
            .map(ToString::to_string),
    );
    if !problems.is_empty() {
        return Err(format!(
            "The review was not written:\n- {}",
            problems.join("\n- ")
        ));
    }
    let current = crate::review::load(file);
    let kept = current.as_ref().map_or(0, |review| {
        review
            .annotations
            .iter()
            .filter(|a| !a.replies.is_empty())
            .count()
    });
    let lines = std::cell::RefCell::new(std::collections::HashMap::<String, Vec<String>>::new());
    let anchor = |path: &str, line: u32| {
        let mut lines = lines.borrow_mut();
        let text = lines.entry(path.to_owned()).or_insert_with(|| {
            std::fs::read_to_string(root.join(path))
                .map(|text| text.lines().map(str::to_owned).collect())
                .unwrap_or_default()
        });
        text.get(usize::try_from(line).ok()?.checked_sub(1)?)
            .map(|line| line.trim_end_matches('\r').to_owned())
    };
    let written = drafts.len();
    let review = annotation::write(current, summary, drafts, anchor, crate::review::now());
    crate::review::save(file, &review)
        .map_err(|error| format!("The review could not be kept: {error}"))?;
    let ids: Vec<&str> = review
        .annotations
        .iter()
        .rev()
        .take(written)
        .rev()
        .map(|a| a.id.as_str())
        .collect();
    let mut text = format!(
        "Wrote your review with {written} annotation{}{}.",
        if written == 1 { "" } else { "s" },
        if ids.is_empty() {
            String::new()
        } else {
            format!(" ({})", ids.join(", "))
        }
    );
    if kept > 0 {
        text.push_str(&format!(
            " Kept {kept} the user replied to; resolve them with `{REPLY_ANNOTATION}` once dealt with."
        ));
    }
    text.push_str(" The user sees it in ukai's diff pane.");
    Ok(text)
}

/// One annotation of `review_diff`'s arguments, as much of it as reads,
/// and what does not: a part that does not read is left out, so the
/// problems found later still name the annotation by its place in the list.
fn draft(item: &Value) -> (annotation::Draft, Vec<String>) {
    let mut problems = Vec::new();
    let text = |key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default()
    };
    let mut line = |key: &str| match item.get(key) {
        None | Some(Value::Null) => None,
        Some(value) => {
            let line = value.as_u64().and_then(|n| u32::try_from(n).ok());
            if line.is_none() {
                problems.push(format!("`{key}` is a line number"));
            }
            line
        }
    };
    let (line, end_line) = (line("line"), line("end_line"));
    let priority = match item.get("priority") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let priority = value.as_str().and_then(Priority::parse);
            if priority.is_none() {
                problems.push("`priority` is p0, p1, p2, or p3".to_owned());
            }
            priority
        }
    };
    let tags = match item.get("tags") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(tags)) if tags.iter().all(Value::is_string) => tags
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(_) => {
            problems.push("`tags` is a list of words".to_owned());
            Vec::new()
        }
    };
    let draft = annotation::Draft {
        path: text("path"),
        line,
        end_line,
        priority,
        tags,
        body: text("body"),
    };
    (draft, problems)
}

fn reply_annotation(file: &Path, arguments: &Value) -> Result<String, String> {
    let id = arguments
        .get("id")
        .and_then(Value::as_str)
        .ok_or("`id` names the annotation, like `a3`.")?;
    let body = arguments.get("body").and_then(Value::as_str);
    let resolved = arguments.get("resolved").and_then(Value::as_bool);
    let mut review = crate::review::load(file)
        .ok_or("You have not reviewed your changes yet; use `review_diff` first.")?;
    annotation::respond(
        &mut review,
        id,
        Author::Agent,
        body,
        resolved,
        crate::review::now(),
    )
    .map_err(|problems| {
        let lines: Vec<String> = problems.iter().map(ToString::to_string).collect();
        format!("Nothing was written: {}", lines.join("; "))
    })?;
    crate::review::save(file, &review)
        .map_err(|error| format!("The review could not be kept: {error}"))?;
    Ok(match resolved {
        Some(true) => format!("Answered and resolved `{id}`."),
        Some(false) => format!("Reopened `{id}`."),
        None => format!("Answered in the thread of `{id}`."),
    })
}

/// The review as the agent reads it back.
fn show_review(review: &Review) -> String {
    let mut text = format!("Summary:\n{}\n", review.summary);
    if review.annotations.is_empty() {
        text.push_str("\nNo annotations.\n");
    }
    for annotation in &review.annotations {
        let at = match (annotation.line, annotation.end_line) {
            (Some(line), Some(end)) => format!("{}:{line}-{end}", annotation.path),
            (Some(line), None) => format!("{}:{line}", annotation.path),
            _ => annotation.path.clone(),
        };
        let mut marks: Vec<String> = annotation
            .priority
            .map(|p| p.name().to_owned())
            .into_iter()
            .collect();
        marks.extend(annotation.tags.iter().cloned());
        if annotation.resolved {
            marks.push("resolved".to_owned());
        }
        text.push_str(&format!(
            "\n`{}` at `{at}`{}:\n{}\n",
            annotation.id,
            if marks.is_empty() {
                String::new()
            } else {
                format!(" ({})", marks.join(", "))
            },
            annotation.body
        ));
        for reply in &annotation.replies {
            let by = match reply.by {
                Author::User => "user",
                Author::Agent => "you",
            };
            text.push_str(&format!("  > {by}: {}\n", reply.body));
        }
    }
    text
}
