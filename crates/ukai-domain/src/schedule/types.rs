//! A schedule, what it runs, and how its runs ended.

use serde::{Deserialize, Serialize};

/// What a schedule runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Task {
    /// `sh -c <command>` in the agent's checkout.
    Command { command: String },
    /// One prompt turn of the agent, in a session of its own.
    Prompt { prompt: String },
    /// One prompt turn in the agent's standing session (see
    /// [`crate::heartbeat`]), so the agent wakes with what it was on.
    Heartbeat { prompt: String },
}

/// The part of a schedule its author sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleSpec {
    pub name: String,
    /// Five fields (minute hour day-of-month month day-of-week) or an alias
    /// such as `@daily`, read at [`Self::utc_offset_minutes`].
    pub cron: String,
    /// The author's offset from UTC when they saved it, e.g. 540 for JST, so
    /// `0 9 * * *` means their nine o'clock. A fixed offset: it does not
    /// follow daylight saving time.
    #[serde(default)]
    pub utc_offset_minutes: i32,
    pub task: Task,
    pub enabled: bool,
}

/// A schedule as the gateway keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    /// The gateway agent it runs.
    pub agent: String,
    #[serde(flatten)]
    pub spec: ScheduleSpec,
    /// Every run of the schedule asks for this workspace (`pod` scope), so
    /// runs share a pod and a client can open a run's session there.
    pub workspace_key: String,
    /// When the schedule was last due, fired or not, in Unix seconds. Saving
    /// the schedule moves it to that moment, so an edit never fires for a
    /// time already past.
    pub last_due: i64,
}

/// Why a run started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Schedule,
    /// "Run now".
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    Running,
    Succeeded,
    Failed {
        message: String,
    },
    /// Stopped by a user.
    Stopped,
    /// The gateway restarted while it ran.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub trigger: Trigger,
    pub started: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<i64>,
    pub outcome: Outcome,
    /// The end of the command's stdout and stderr, or of the agent's messages.
    #[serde(default)]
    pub output: String,
    /// Whether `output` lost its beginning.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// The ACP session of a prompt or heartbeat run, to open in a pane
    /// afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// A schedule as listed: with when it fires next and how it last went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleInfo {
    #[serde(flatten)]
    pub schedule: Schedule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<Run>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_schedule_reads_back_flat() {
        let info = ScheduleInfo {
            schedule: Schedule {
                id: "a1".into(),
                agent: "claude".into(),
                spec: ScheduleSpec {
                    name: "Nightly".into(),
                    cron: "0 3 * * *".into(),
                    utc_offset_minutes: 540,
                    task: Task::Prompt {
                        prompt: "triage".into(),
                    },
                    enabled: true,
                },
                workspace_key: "s-a1".into(),
                last_due: 1,
            },
            next_due: Some(2),
            last_run: None,
        };
        let json = serde_json::to_value(&info).unwrap_or_default();
        assert_eq!(json["cron"], "0 3 * * *");
        assert_eq!(json["task"]["kind"], "prompt");
        assert_eq!(
            serde_json::from_value::<ScheduleInfo>(json).ok(),
            Some(info)
        );
    }
}
