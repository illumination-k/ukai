//! From ACP schema types to [`SessionEvent`]s.

use agent_client_protocol::UntypedMessage;
use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::schema::v1::{
    AvailableCommandInput, ContentBlock, ContentChunk, PlanEntryStatus, PromptResponse,
    SessionConfigKind, SessionConfigOption, SessionConfigSelectOptions, SessionNotification,
    SessionUpdate, ToolCallContent, ToolCallStatus,
};

use super::{
    BACKGROUND_METHOD, Background, BackgroundKind, ConfigChoice, ConfigOption, ConfigValue, Cost,
    FileDiff, PROGRESS_METHOD, PlanItem, SessionEvent, SlashCommand, TURN_STATE_METHOD, TokenUsage,
    ToolStatus, Usage,
};

/// What a relay, which passes the agent's messages on as they are, makes of
/// them to measure turns (`ukai_relay::metrics`): the event of a
/// `session/update` notification's params, as a client would hear it live.
pub fn update_event(params: &serde_json::Value) -> Option<SessionEvent> {
    translate_params(params, false)
}

/// The event of a `session/update` notification's `params`. An update the
/// ACP schema does not know is read as one of the agent's background work.
pub(super) fn translate_params(
    params: &serde_json::Value,
    replaying: bool,
) -> Option<SessionEvent> {
    match serde_json::from_value::<SessionNotification>(params.clone()) {
        Ok(notification) => translate_update(notification.update, replaying),
        Err(_) => background_update(params.get("update")?),
    }
}

/// What a client declares in `clientCapabilities._meta` to be told of the
/// work an agent leaves running past its turn: the `asyncTasks` capability
/// of the extension claude-agent-acp implements for JetBrains AIR. The agent
/// then sends [`background_update`]'s updates.
pub fn background_capability() -> serde_json::Map<String, serde_json::Value> {
    let meta = serde_json::json!({
        "jetbrains": { "air": { "version": 1, "capabilities": ["asyncTasks"] } }
    });
    match meta {
        serde_json::Value::Object(meta) => meta,
        _ => serde_json::Map::new(),
    }
}

/// The `async_task_*` updates of that extension: `async_task_spawned` names
/// a task (`taskType` `turn` is a turn the agent runs with no prompt), and
/// `async_task_state_update` ends it with `completed`, `failed`, or
/// `stopped`. `async_task_progress` changes nothing a pane shows.
fn background_update(update: &serde_json::Value) -> Option<SessionEvent> {
    let text = |key: &str| {
        update
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let id = text("asyncTaskId")?.to_owned();
    match text("sessionUpdate")? {
        "async_task_spawned" => Some(SessionEvent::BackgroundStarted(Background {
            id,
            title: text("description")
                .or_else(|| text("name"))
                .unwrap_or("background task")
                .to_owned(),
            kind: match text("taskType") {
                Some("turn") => BackgroundKind::Turn,
                _ => BackgroundKind::Task,
            },
        })),
        "async_task_state_update" => matches!(text("state")?, "completed" | "failed" | "stopped")
            .then_some(SessionEvent::BackgroundEnded { id }),
        _ => None,
    }
}

/// Likewise, the settings in a session setup's or `session/set_config_option`'s
/// `configOptions`.
pub fn config_event(options: &serde_json::Value) -> Option<SessionEvent> {
    let options = serde_json::from_value::<Vec<SessionConfigOption>>(options.clone()).ok()?;
    Some(SessionEvent::ConfigChanged {
        options: config_options(options),
    })
}

/// Likewise, the end of a turn from its `session/prompt` response: its
/// `result`, else its `error`'s message.
pub fn turn_end_event(response: &serde_json::Value) -> SessionEvent {
    match response
        .get("result")
        .and_then(|result| serde_json::from_value::<PromptResponse>(result.clone()).ok())
    {
        Some(result) => SessionEvent::TurnEnded {
            stop_reason: serde_label(&result.stop_reason),
            tokens: result.usage.map(TokenUsage::from),
        },
        None => SessionEvent::PromptFailed {
            message: response
                .pointer("/error/message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("the agent did not answer the prompt")
                .to_owned(),
        },
    }
}

/// ukai's own notifications from a relay or gateway in front of an agent.
pub(super) fn translate_extension(message: &UntypedMessage) -> Option<SessionEvent> {
    let params = message.params();
    match message.method() {
        PROGRESS_METHOD => Some(SessionEvent::Preparing {
            message: params.get("message")?.as_str()?.to_owned(),
        }),
        BACKGROUND_METHOD => {
            let id = params.get("id")?.as_str()?.to_owned();
            match params.get("state")?.as_str()? {
                "running" => Some(SessionEvent::BackgroundStarted(Background {
                    title: params
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&id)
                        .to_owned(),
                    id,
                    kind: BackgroundKind::Task,
                })),
                "ended" => Some(SessionEvent::BackgroundEnded { id }),
                _ => None,
            }
        }
        TURN_STATE_METHOD => match params.get("state")?.as_str()? {
            "running" => Some(SessionEvent::TurnRunning),
            "idle" => Some(SessionEvent::TurnEnded {
                stop_reason: params
                    .get("stopReason")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("end_turn")
                    .to_owned(),
                tokens: params
                    .get("usage")
                    .and_then(|usage| {
                        serde_json::from_value::<agent_client_protocol::schema::v1::Usage>(
                            usage.clone(),
                        )
                        .ok()
                    })
                    .map(TokenUsage::from),
            }),
            _ => None,
        },
        _ => None,
    }
}

/// `replaying`: a `session/load` is in progress, so user turns are history
/// to show rather than echoes of a prompt the UI already displays.
pub(super) fn translate_update(update: SessionUpdate, replaying: bool) -> Option<SessionEvent> {
    let parent = subagent_parent(&update);
    let event = translate_own_update(update, replaying)?;
    Some(match parent {
        Some(parent) => SessionEvent::Subagent {
            parent,
            event: Box::new(event),
        },
        None => event,
    })
}

/// The tool call that started the subagent `update` comes from, which
/// claude-agent-acp names in `_meta.claudeCode.parentToolUseId`.
fn subagent_parent(update: &SessionUpdate) -> Option<String> {
    let meta = match update {
        SessionUpdate::AgentMessageChunk(chunk) | SessionUpdate::AgentThoughtChunk(chunk) => {
            chunk.meta.as_ref()
        }
        SessionUpdate::ToolCall(call) => call.meta.as_ref(),
        SessionUpdate::ToolCallUpdate(update) => update.meta.as_ref(),
        _ => None,
    }?;
    let parent = meta.get("claudeCode")?.get("parentToolUseId")?.as_str()?;
    Some(parent.to_owned())
}

fn translate_own_update(update: SessionUpdate, replaying: bool) -> Option<SessionEvent> {
    Some(match update {
        SessionUpdate::UserMessageChunk(ContentChunk { content, .. }) if replaying => match content
        {
            ContentBlock::Image(image) => SessionEvent::UserImage {
                url: data_url(&image.mime_type, &image.data),
            },
            content => SessionEvent::UserMessage {
                text: content_text(content)?,
            },
        },
        SessionUpdate::AgentMessageChunk(ContentChunk { content, .. }) => {
            SessionEvent::AgentMessage {
                text: content_text(content)?,
            }
        }
        SessionUpdate::AgentThoughtChunk(ContentChunk { content, .. }) => {
            SessionEvent::AgentThought {
                text: content_text(content)?,
            }
        }
        SessionUpdate::ToolCall(call) => SessionEvent::ToolCall {
            id: call.tool_call_id.0.to_string(),
            title: call.title,
            kind: serde_label(&call.kind),
            status: tool_status(call.status),
            diffs: file_diffs(call.content),
        },
        SessionUpdate::ToolCallUpdate(update) => SessionEvent::ToolCallUpdate {
            id: update.tool_call_id.0.to_string(),
            title: update.fields.title,
            status: update.fields.status.map(tool_status),
            diffs: update.fields.content.map(file_diffs),
        },
        SessionUpdate::Plan(plan) => SessionEvent::Plan {
            entries: plan
                .entries
                .into_iter()
                .map(|entry| PlanItem {
                    content: entry.content,
                    done: matches!(entry.status, PlanEntryStatus::Completed),
                    active: matches!(entry.status, PlanEntryStatus::InProgress),
                })
                .collect(),
        },
        SessionUpdate::UsageUpdate(usage) => SessionEvent::Usage(Usage {
            used: usage.used,
            size: usage.size,
            cost: usage.cost.map(|cost| Cost {
                amount: cost.amount,
                currency: cost.currency,
            }),
        }),
        SessionUpdate::ConfigOptionUpdate(update) => SessionEvent::ConfigChanged {
            options: config_options(update.config_options),
        },
        SessionUpdate::AvailableCommandsUpdate(update) => SessionEvent::Commands {
            commands: update
                .available_commands
                .into_iter()
                .map(|command| SlashCommand {
                    hint: match command.input {
                        Some(AvailableCommandInput::Unstructured(input)) => Some(input.hint),
                        _ => None,
                    },
                    name: command.name,
                    description: command.description,
                })
                .collect(),
        },
        SessionUpdate::SessionInfoUpdate(info) => match info.title {
            MaybeUndefined::Undefined => return None,
            MaybeUndefined::Null => SessionEvent::Title { title: None },
            MaybeUndefined::Value(title) => SessionEvent::Title { title: Some(title) },
        },
        // Echoes of our own prompt, modes, and the rest are not shown yet.
        _ => return None,
    })
}

/// The options of kinds this client knows; others are left out.
pub(super) fn config_options(options: Vec<SessionConfigOption>) -> Vec<ConfigOption> {
    options
        .into_iter()
        .filter_map(|option| {
            let value = match option.kind {
                SessionConfigKind::Select(select) => ConfigValue::Select {
                    current: select.current_value.0.to_string(),
                    choices: match select.options {
                        SessionConfigSelectOptions::Ungrouped(options) => options
                            .into_iter()
                            .map(|choice| (None, choice))
                            .collect::<Vec<_>>(),
                        SessionConfigSelectOptions::Grouped(groups) => groups
                            .into_iter()
                            .flat_map(|group| {
                                let name = group.name;
                                group
                                    .options
                                    .into_iter()
                                    .map(move |choice| (Some(name.clone()), choice))
                            })
                            .collect(),
                        _ => Vec::new(),
                    }
                    .into_iter()
                    .map(|(group, choice)| ConfigChoice {
                        value: choice.value.0.to_string(),
                        name: choice.name,
                        description: choice.description,
                        group,
                    })
                    .collect(),
                },
                SessionConfigKind::Boolean(boolean) => ConfigValue::Toggle(boolean.current_value),
                _ => return None,
            };
            Some(ConfigOption {
                id: option.id.0.to_string(),
                name: option.name,
                description: option.description,
                category: option.category.as_ref().map(serde_label),
                value,
            })
        })
        .collect()
}

/// A `data:` URL of `base64` data.
pub(super) fn data_url(mime_type: &str, base64: &str) -> String {
    format!("data:{mime_type};base64,{base64}")
}

/// Text to show for a content block; `None` for content not rendered yet.
fn content_text(content: ContentBlock) -> Option<String> {
    match content {
        ContentBlock::Text(text) => Some(text.text),
        ContentBlock::ResourceLink(link) => Some(format!("[{}]({})", link.name, link.uri)),
        ContentBlock::Image(_) => Some("[image]".to_owned()),
        _ => None,
    }
}

fn file_diffs(content: Vec<ToolCallContent>) -> Vec<FileDiff> {
    content
        .into_iter()
        .filter_map(|content| match content {
            ToolCallContent::Diff(diff) => Some(FileDiff {
                path: diff.path,
                old_text: diff.old_text,
                new_text: diff.new_text,
            }),
            _ => None,
        })
        .collect()
}

fn tool_status(status: ToolCallStatus) -> ToolStatus {
    match status {
        ToolCallStatus::InProgress => ToolStatus::InProgress,
        ToolCallStatus::Completed => ToolStatus::Completed,
        ToolCallStatus::Failed => ToolStatus::Failed,
        _ => ToolStatus::Pending,
    }
}

/// The wire name of a unit-like schema enum, e.g. `end_turn` for `StopReason::EndTurn`.
pub(super) fn serde_label(value: &impl serde::Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(label)) => label,
        _ => "unknown".to_owned(),
    }
}
