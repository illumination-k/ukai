//! Schedules: commands and prompts a gateway agent runs on a cron pattern.
//! The gateway keeps them and fires them, so they run while ukai is closed;
//! the app lists every project's in the sidebar, edits them in a schedule
//! pane, and reads their runs back.
//!
//! A prompt run is a session of its own in the schedule's workspace. Once it
//! is over, or while it waits on a permission request, the user can open
//! that session in a pane to read the whole turn, answer, or carry on.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use dioxus::prelude::*;
use time::{OffsetDateTime, UtcOffset};
use ukai_acp::schedules::{SchedulesEndpoint, SchedulesError};
use ukai_acp::{PaneWorkspace, WorkspaceScope};
use ukai_config::AgentSpec;
use ukai_core::{PaneContent, ProjectId};
use ukai_domain::schedule::{Outcome, ScheduleInfo};

use crate::agent_pane::connect;
use crate::follow::Workspace;
use crate::layout::launch_target;
use crate::projects::AppSignals;

mod pane;
mod sidebar;

pub use pane::ScheduleView;
pub use sidebar::{FollowSchedules, ScheduleNode};

/// How often the app asks the gateways for their schedules.
const LIST_EVERY: Duration = Duration::from_secs(15);
/// How often an open schedule pane asks for its schedule and runs.
const PANE_EVERY: Duration = Duration::from_secs(4);

/// `error` as the user reads it, one problem per line.
fn explain(error: &SchedulesError) -> Vec<String> {
    match error {
        SchedulesError::Refused(problems) => problems.clone(),
        SchedulesError::NotFound => vec![
            "The gateway does not know this schedule or agent; it may need upgrading.".to_owned(),
        ],
        other => vec![other.to_string()],
    }
}

/// Ask the schedule listings and open schedule panes to read again.
fn refresh(app: AppSignals) {
    let mut revision = app.schedule_revision;
    *revision.write() += 1;
}

/// Show a schedule (or a new one, with `schedule` `None`) where
/// [`launch_target`] puts it, or focus the pane that already shows it.
pub fn open_schedule(app: AppSignals, project: &ProjectId, agent: &str, schedule: Option<String>) {
    let mut layout = app.layout;
    let shown = schedule.as_ref().and_then(|id| {
        layout.peek().contents().find_map(|(pane, content)| {
            matches!(content, PaneContent::Schedule { schedule: Some(s), .. } if s == id)
                .then_some(pane)
        })
    });
    if let Some(pane) = shown {
        layout.write().focus(pane);
        return;
    }
    if let Some(pane) = launch_target(app) {
        let mut layout = layout.write();
        layout.set_content(
            pane,
            PaneContent::Schedule {
                project: project.clone(),
                agent: agent.to_owned(),
                schedule,
            },
        );
        layout.focus(pane);
    }
}

/// Open the session of a prompt run in a pane, in the schedule's workspace.
fn open_run_session(app: AppSignals, project: &ProjectId, info: &ScheduleInfo, session: &str) {
    let Some(pane) = launch_target(app) else {
        return;
    };
    let mut layout = app.layout;
    {
        let mut layout = layout.write();
        layout.set_content(
            pane,
            PaneContent::Agent {
                project: project.clone(),
                agent: info.schedule.agent.clone(),
                session: Some(session.to_owned()),
                workspace: Some(PaneWorkspace {
                    key: info.schedule.workspace_key.clone(),
                    scope: WorkspaceScope::Pod,
                }),
            },
        );
        layout.focus(pane);
    }
    connect(app, pane, true);
}

/// The machine's offset from UTC, read once at startup: `time` can only read
/// it while the process has a single thread.
static LOCAL_OFFSET: OnceLock<UtcOffset> = OnceLock::new();

/// Read the local offset; call before any thread starts. UTC if it cannot be read.
pub fn read_local_offset() {
    let _ = LOCAL_OFFSET.set(UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC));
}

fn local_offset() -> UtcOffset {
    LOCAL_OFFSET.get().copied().unwrap_or(UtcOffset::UTC)
}

pub(crate) fn local_now() -> OffsetDateTime {
    OffsetDateTime::now_utc().to_offset(local_offset())
}

/// `at` as the user reads it: time today, else date and time.
fn when(at: OffsetDateTime, now: OffsetDateTime) -> String {
    let at = at.to_offset(now.offset());
    let clock = format!("{:02}:{:02}", at.hour(), at.minute());
    if at.date() == now.date() {
        clock
    } else if at.year() == now.year() {
        let month = at.month().to_string();
        format!("{} {} {clock}", month.get(..3).unwrap_or(&month), at.day())
    } else {
        format!(
            "{}-{:02}-{:02} {clock}",
            at.year(),
            u8::from(at.month()),
            at.day()
        )
    }
}

pub(crate) fn when_unix(seconds: i64, now: OffsetDateTime) -> String {
    OffsetDateTime::from_unix_timestamp(seconds).map_or_else(|_| String::new(), |at| when(at, now))
}

/// The dot class and short label of a schedule, as the sidebar shows it.
fn state_of(info: &ScheduleInfo, now: OffsetDateTime) -> (&'static str, String) {
    let last = info.last_run.as_ref().map(|run| &run.outcome);
    if last == Some(&Outcome::Running) {
        return ("busy", "running".to_owned());
    }
    let next = info
        .next_due
        .map(|next| format!("next {}", when_unix(next, now)));
    match last {
        Some(Outcome::Failed { .. }) => ("closed", next.unwrap_or_else(|| "failed".to_owned())),
        _ if !info.schedule.spec.enabled => ("idle", "off".to_owned()),
        _ => ("ready", next.unwrap_or_default()),
    }
}

/// What one gateway agent listed.
pub type Listing = (String, Result<Vec<ScheduleInfo>, String>);

/// What each project's gateway agents last listed, kept by
/// [`FollowSchedules`].
pub type ScheduleListings = Signal<HashMap<ProjectId, Vec<Listing>>>;

/// Where `workspace`'s agent keeps its schedules. They are the agent's, so
/// the workspace is always the shared one.
fn resolve(spec: &AgentSpec, workspace: &Workspace) -> Result<SchedulesEndpoint, String> {
    crate::follow::found(
        SchedulesEndpoint::resolve(spec, ukai_acp::system_lookup),
        || {
            format!(
                "agent `{}` is not a gateway agent, so it keeps no schedules",
                workspace.agent
            )
        },
    )
}

/// A schedule's title for its pane header.
pub fn schedule_label(names: &HashMap<String, String>, schedule: Option<&String>) -> String {
    match schedule {
        None => "New schedule".to_owned(),
        Some(id) => names
            .get(id)
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "Schedule".to_owned()),
    }
}
