//! A heartbeat run (see "ハートビート" in `docs/design.md`): a schedule's
//! prompt sent to its agent's standing session, the one prompted last in
//! the agent's workspaces other than the schedules' own, rather than to a
//! session of the run's own. So a secretary wakes with what it and the user
//! were on, and what it finds shows in the pane the user talks to it in.
//!
//! The prompt goes to the relay with no client attached, as a secretary's
//! does, so the user's pane keeps the session. A session whose turn is
//! running is left alone: the beat is skipped. With no session at all, one
//! is started in the agent's shared workspace, starting its pod.

use std::sync::Arc;
use std::time::Duration;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::StatusCode;
use tokio::sync::oneshot;
use ukai_domain::heartbeat::{SCHEDULE_KEY_PREFIX, marked, standing};
use ukai_domain::schedule::{Outcome, Schedule};
use ukai_domain::secretary::{Entry, EntryKind, PromptBody, SessionSummary, Started};

use crate::Gateway;
use crate::cluster::RelayEndpoint;

/// How often a run asks the relay whether its turn has ended.
const POLL: Duration = Duration::from_secs(5);

/// How many times in a row the relay may fail to answer before the run
/// gives up on it.
const UNANSWERED_MAX: u32 = 6;

/// How many times a start is tried while the agent is still starting, and
/// how long between.
const START_TRIES: u32 = 20;
const START_RETRY: Duration = Duration::from_secs(3);

/// How long a start may take: the relay waits two minutes for the agent.
const START_TIMEOUT: Duration = Duration::from_secs(150);

/// How much of the session's end is read for the run's output.
const OUTPUT_ENTRIES: usize = 50;

/// Send `prompt` to the standing session of `schedule`'s agent and follow
/// the turn to its end.
pub async fn run(
    gateway: &Arc<Gateway>,
    schedule: &Schedule,
    prompt: &str,
    mut stop: oneshot::Receiver<()>,
) -> Outcome {
    let id = schedule.id.as_str();
    let text = marked(&schedule.spec.name, prompt);
    let sent = tokio::select! {
        sent = send(gateway, schedule, text) => sent,
        _ = &mut stop => return Outcome::Stopped,
    };
    let beat = match sent {
        Ok(Sent::Prompted(beat)) => beat,
        Ok(Sent::Skipped) => {
            gateway
                .schedules
                .append(id, "Skipped: the standing session's turn was running.\n");
            return Outcome::Succeeded;
        }
        Err(why) => return failed(why),
    };
    gateway.schedules.record_session(id, beat.session.clone());
    let ended = tokio::select! {
        ended = follow(gateway, id, &beat) => ended,
        _ = &mut stop => {
            // Nothing but a client of the session can cancel its turn.
            gateway.schedules.append(
                id,
                "\nNo longer followed; the turn goes on in its session. Cancel it there.\n",
            );
            return Outcome::Stopped;
        }
    };
    let stop_reason = match ended {
        Ok(stop_reason) => stop_reason,
        Err(why) => return failed(why),
    };
    match transcript(gateway, &beat).await {
        Ok(entries) => gateway.schedules.append(id, &output(&entries)),
        Err(why) => tracing::warn!(schedule = %id, %why, "cannot read a heartbeat's reply"),
    }
    match stop_reason.as_deref() {
        Some("end_turn") => Outcome::Succeeded,
        Some(other) => failed(format!("the turn ended: {other}")),
        None => failed("the turn ended without saying how".to_owned()),
    }
}

fn failed(message: String) -> Outcome {
    Outcome::Failed { message }
}

/// A prompt that went out: where, and when its session was prompted before.
struct Beat {
    relay: RelayEndpoint,
    session: String,
    before: Option<i64>,
}

enum Sent {
    Prompted(Beat),
    /// The standing session's turn is running.
    Skipped,
}

async fn send(gateway: &Arc<Gateway>, schedule: &Schedule, text: String) -> Result<Sent, String> {
    let pods = gateway
        .cluster
        .running_pods()
        .await
        .map_err(|error| format!("cannot list the agent's workspaces: {error}"))?;
    let pods: Vec<_> = pods
        .into_iter()
        .filter(|pod| pod.agent == schedule.agent && !is_a_schedules(pod.pane.as_deref()))
        .collect();
    let listed =
        futures::future::join_all(pods.iter().map(|pod| sessions(gateway, &pod.relay))).await;
    // A relay that does not answer has no session to choose.
    let listed: Vec<Vec<SessionSummary>> =
        listed.into_iter().map(Result::unwrap_or_default).collect();
    let chosen = standing(&listed).and_then(|(workspace, session)| {
        Some((pods.get(workspace)?, listed.get(workspace)?.get(session)?))
    });
    let body = PromptBody { text };
    let Some((pod, summary)) = chosen else {
        return start(gateway, schedule, &body).await.map(Sent::Prompted);
    };
    if summary.running {
        return Ok(Sent::Skipped);
    }
    let response = gateway
        .http
        .post(
            pod.relay
                .sessions_url(&session_path(&summary.id, "/prompt")),
        )
        .bearer_auth(&pod.relay.token)
        .json(&body)
        .send()
        .await
        .map_err(|error| unreachable(&error))?;
    match response.status() {
        code if code.is_success() => Ok(Sent::Prompted(Beat {
            relay: pod.relay.clone(),
            session: summary.id.clone(),
            before: summary.prompted,
        })),
        // A turn began since the listing.
        StatusCode::CONFLICT => Ok(Sent::Skipped),
        code => Err(format!("the workspace's relay answered {code}")),
    }
}

/// Whether a workspace with the pane key `pane` is a schedule's own.
fn is_a_schedules(pane: Option<&str>) -> bool {
    pane.is_some_and(|key| key.starts_with(SCHEDULE_KEY_PREFIX))
}

/// Start a session with the prompt in the agent's shared workspace,
/// starting its pod if it has none.
async fn start(
    gateway: &Arc<Gateway>,
    schedule: &Schedule,
    body: &PromptBody,
) -> Result<Beat, String> {
    let plan = crate::access::plan(gateway, &schedule.agent, None)
        .map_err(|_| format!("the gateway has no agent `{}`", schedule.agent))?;
    let id = schedule.id.as_str();
    let pod = gateway
        .cluster
        .ensure_pod(&plan, &gateway.runtime, |message| {
            tracing::debug!(schedule = %id, %message, "waiting for the workspace");
        })
        .await
        .map_err(|error| error.to_string())?;
    let relay = RelayEndpoint::of(&pod).ok_or("the workspace's pod has no address")?;
    let mut tries = 0;
    loop {
        tries += 1;
        let response = gateway
            .http
            .post(relay.sessions_url(""))
            .bearer_auth(&relay.token)
            .timeout(START_TIMEOUT)
            .json(body)
            .send()
            .await
            .map_err(|error| unreachable(&error))?;
        let code = response.status();
        if code.is_success() {
            let started = response
                .json::<Started>()
                .await
                .map_err(|error| unreachable(&error))?;
            return Ok(Beat {
                relay,
                session: started.session,
                before: None,
            });
        }
        // A pod just ready may hold an agent that has not initialized yet.
        if code != StatusCode::UNPROCESSABLE_ENTITY || tries >= START_TRIES {
            let why = response.text().await.unwrap_or_default();
            return Err(format!("the agent started no session: {why} ({code})"));
        }
        tokio::time::sleep(START_RETRY).await;
    }
}

/// Wait for the beat's turn to end, and return how it did.
async fn follow(gateway: &Arc<Gateway>, id: &str, beat: &Beat) -> Result<Option<String>, String> {
    let mut seen = Seen::default();
    let mut unanswered = 0;
    let mut told_waiting = false;
    loop {
        tokio::time::sleep(POLL).await;
        let summary = match sessions(gateway, &beat.relay).await {
            Ok(sessions) => sessions
                .into_iter()
                .find(|summary| summary.id == beat.session)
                .ok_or("the session is gone from its workspace")?,
            Err(why) => {
                unanswered += 1;
                if unanswered >= UNANSWERED_MAX {
                    return Err(format!("the workspace stopped answering: {why}"));
                }
                continue;
            }
        };
        unanswered = 0;
        if summary.waiting && !told_waiting {
            told_waiting = true;
            gateway.schedules.append(
                id,
                "⏸ The agent waits for an answer. Open the session to give it.\n",
            );
        }
        if seen.ended(&summary, beat.before) {
            return Ok(summary.stop_reason);
        }
    }
}

/// What a run has seen of its turn, to tell its end from the moment before
/// the relay showed it running.
#[derive(Debug, Default)]
struct Seen {
    running: bool,
    idle: u32,
}

impl Seen {
    /// Whether the turn the beat began has ended, as `summary` shows the
    /// session now. A session not running ended it if it was seen running
    /// or shows the beat's prompt; one that shows neither twice over ended
    /// it within the second it was last prompted in.
    fn ended(&mut self, summary: &SessionSummary, before: Option<i64>) -> bool {
        if summary.running {
            self.running = true;
            return false;
        }
        self.idle += 1;
        self.running || summary.prompted != before || self.idle > 1
    }
}

async fn sessions(gateway: &Gateway, relay: &RelayEndpoint) -> Result<Vec<SessionSummary>, String> {
    crate::secretary::listed(gateway, relay).await
}

async fn transcript(gateway: &Gateway, beat: &Beat) -> Result<Vec<Entry>, String> {
    let path = session_path(
        &beat.session,
        &format!("/transcript?limit={OUTPUT_ENTRIES}"),
    );
    gateway
        .http
        .get(beat.relay.sessions_url(&path))
        .bearer_auth(&beat.relay.token)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| unreachable(&error))?
        .json::<Vec<Entry>>()
        .await
        .map_err(|error| unreachable(&error))
}

/// What the agent said and did since the last prompt in `entries`.
fn output(entries: &[Entry]) -> String {
    let turn = entries
        .iter()
        .rposition(|entry| entry.kind == EntryKind::User)
        .map_or(0, |prompt| prompt + 1);
    let mut text = String::new();
    for entry in entries.iter().skip(turn) {
        match entry.kind {
            EntryKind::Agent => text.push_str(&entry.text),
            EntryKind::Tool => text.push_str(&format!("\n▸ {}\n", entry.text)),
            EntryKind::User => {}
        }
    }
    text
}

fn session_path(session: &str, then: &str) -> String {
    format!("/{}{then}", utf8_percent_encode(session, NON_ALPHANUMERIC))
}

fn unreachable(error: &reqwest::Error) -> String {
    // The error names the relay's address, which is of no use to a reader.
    tracing::warn!(%error, "cannot reach a workspace's relay for a heartbeat");
    "cannot reach the workspace's relay".to_owned()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::shared(None, false)]
    #[case::a_panes(Some("0f3a"), false)]
    #[case::a_schedules(Some("schedule-a1b2"), true)]
    fn a_schedules_workspace_holds_no_standing_session(
        #[case] pane: Option<&str>,
        #[case] is: bool,
    ) {
        assert_eq!(is_a_schedules(pane), is);
    }

    fn summary(running: bool, prompted: Option<i64>) -> SessionSummary {
        SessionSummary {
            running,
            prompted,
            ..SessionSummary::default()
        }
    }

    #[rstest]
    #[case::running(&[(true, Some(9))], false)]
    #[case::ran_and_stopped(&[(true, Some(9)), (false, Some(9))], true)]
    #[case::over_before_the_first_look(&[(false, Some(9))], true)]
    #[case::not_shown_yet(&[(false, Some(5))], false)]
    #[case::within_the_second_of_the_last_prompt(&[(false, Some(5)), (false, Some(5))], true)]
    fn tells_the_end_of_the_turn(#[case] looks: &[(bool, Option<i64>)], #[case] ended: bool) {
        let mut seen = Seen::default();
        let last = looks
            .iter()
            .map(|(running, prompted)| seen.ended(&summary(*running, *prompted), Some(5)))
            .last();
        assert_eq!(last, Some(ended));
    }

    #[test]
    fn the_output_is_the_last_turns() {
        let entry = |kind, text: &str| Entry {
            kind,
            text: text.to_owned(),
        };
        let entries = [
            entry(EntryKind::User, "earlier"),
            entry(EntryKind::Agent, "old reply"),
            entry(EntryKind::User, "beat"),
            entry(EntryKind::Tool, "list_workspaces"),
            entry(EntryKind::Agent, "HEARTBEAT_OK"),
        ];
        assert_eq!(output(&entries), "\n▸ list_workspaces\nHEARTBEAT_OK");
        assert_eq!(output(entries.get(..3).unwrap_or_default()), "");
    }
}
