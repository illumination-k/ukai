//! Folding the agent's events into entries, and putting a replayed history
//! together with what only this client knew.

use ukai_acp::{SessionEvent, ToolStatus};

use super::Entry;

/// What a reconnect shows: the history as the agent `replay`ed it, which has
/// everything the agent did (also while the connection was down), with what
/// only this client knew put back where it was (`shown`).
///
/// - Notices, `!` commands, written files, and answered permission requests
///   keep their place after the agent's entries that came before them.
/// - Prompts keep their attachments as they were shown: a replay has the
///   images only, and without their names.
/// - Unanswered permission requests go: they were the old connection's, and
///   the agent asks again over the new one.
/// - Prompts the replay does not have stay at the end: the last `unsent` go
///   out now; any before them were lost with the connection, which a notice
///   says.
pub(super) fn reconcile(shown: Vec<Entry>, replay: Vec<Entry>, unsent: usize) -> Vec<Entry> {
    // Each entry only this client knows, with how many of the agent's
    // entries came before it.
    let mut local = Vec::new();
    let mut agent = Vec::new();
    for entry in shown {
        match entry {
            Entry::Permission { answer: None, .. } => {}
            Entry::Notice { .. }
            | Entry::Shell { .. }
            | Entry::FileWritten { .. }
            | Entry::Permission { .. } => local.push((agent.len(), entry)),
            Entry::User { .. }
            | Entry::Agent { .. }
            | Entry::Thought { .. }
            | Entry::Tool { .. }
            | Entry::Plan { .. } => agent.push(entry),
        }
    }
    let is_user = |entry: &Entry| matches!(entry, Entry::User { .. });
    let replayed_prompts = replay.iter().filter(|entry| is_user(entry)).count();
    // Where the prompts the replay lacks begin among the agent's entries.
    let cut = agent
        .iter()
        .enumerate()
        .filter(|(_, entry)| is_user(entry))
        .nth(replayed_prompts)
        .map_or(agent.len(), |(index, _)| index);
    let beyond = agent.split_off(cut);
    let mut attachments = agent.into_iter().filter_map(|entry| match entry {
        Entry::User { attachments, .. } => Some(attachments),
        _ => None,
    });
    let mut local = local.into_iter().peekable();
    let mut merged = Vec::new();
    for (index, mut entry) in replay.into_iter().enumerate() {
        while let Some((_, kept)) = local.next_if(|(at, _)| *at <= index && *at < cut) {
            merged.push(kept);
        }
        if let Entry::User {
            attachments: replayed,
            ..
        } = &mut entry
            && let Some(shown) = attachments.next()
            && !shown.is_empty()
        {
            *replayed = shown;
        }
        merged.push(entry);
    }
    while let Some((_, kept)) = local.next_if(|(at, _)| *at <= cut) {
        merged.push(kept);
    }
    let lost = beyond
        .iter()
        .filter(|entry| is_user(entry))
        .count()
        .saturating_sub(unsent);
    for (index, entry) in beyond.into_iter().enumerate() {
        while let Some((_, kept)) = local.next_if(|(at, _)| *at <= cut + index) {
            merged.push(kept);
        }
        merged.push(entry);
    }
    merged.extend(local.map(|(_, kept)| kept));
    if lost > 0 {
        merged.push(Entry::Notice {
            text: "the connection dropped before the agent got the last message; send it again"
                .to_owned(),
            error: true,
        });
    }
    merged
}

/// Folds a message, thought, or tool call into `entries`, the transcript's
/// own or those of a subagent: consecutive chunks join, and a tool call
/// updates its entry wherever it is. Other events are left out.
pub(super) fn fold(entries: &mut Vec<Entry>, event: SessionEvent) {
    match event {
        SessionEvent::AgentMessage { text } => match entries.last_mut() {
            Some(Entry::Agent { text: last }) => last.push_str(&text),
            _ => entries.push(Entry::Agent { text }),
        },
        SessionEvent::AgentThought { text } => match entries.last_mut() {
            Some(Entry::Thought { text: last }) => last.push_str(&text),
            _ => entries.push(Entry::Thought { text }),
        },
        SessionEvent::ToolCall {
            id,
            title,
            kind,
            status,
            diffs,
        } => match tool_mut(entries, &id) {
            Some(Entry::Tool {
                title: t,
                kind: k,
                status: s,
                diffs: d,
                ..
            }) => {
                *t = title;
                *k = kind;
                *s = status;
                *d = diffs;
            }
            _ => entries.push(Entry::Tool {
                id,
                title,
                kind,
                status,
                diffs,
                children: Vec::new(),
            }),
        },
        SessionEvent::ToolCallUpdate {
            id,
            title,
            status,
            diffs,
        } => match tool_mut(entries, &id) {
            Some(Entry::Tool {
                title: t,
                status: s,
                diffs: d,
                ..
            }) => {
                if let Some(title) = title {
                    *t = title;
                }
                if let Some(status) = status {
                    *s = status;
                }
                if let Some(diffs) = diffs {
                    *d = diffs;
                }
            }
            // An update for a call we never saw: show it rather than drop it.
            _ => entries.push(Entry::Tool {
                title: title.unwrap_or_else(|| id.clone()),
                id,
                kind: "other".to_owned(),
                status: status.unwrap_or(ToolStatus::Pending),
                diffs: diffs.unwrap_or_default(),
                children: Vec::new(),
            }),
        },
        _ => {}
    }
}

/// The latest entry of tool call `id`, among `entries` or the entries of
/// their subagents.
pub(super) fn tool_mut<'a>(entries: &'a mut [Entry], id: &str) -> Option<&'a mut Entry> {
    entries.iter_mut().rev().find_map(|entry| {
        if matches!(entry, Entry::Tool { id: tid, .. } if tid == id) {
            return Some(entry);
        }
        match entry {
            Entry::Tool { children, .. } => tool_mut(children, id),
            _ => None,
        }
    })
}
