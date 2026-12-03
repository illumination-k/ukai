use rstest::rstest;

use super::*;

fn folded(events: impl IntoIterator<Item = SessionEvent>) -> Transcript {
    let mut transcript = Transcript::default();
    for event in events {
        transcript.apply(event);
    }
    transcript
}

fn ready(agent: Option<&str>, restore: RestoreOutcome) -> SessionEvent {
    SessionEvent::Ready {
        agent: agent.map(str::to_owned),
        session_id: "s".into(),
        restore,
        prompt: PromptCaps::default(),
        config: Vec::new(),
        list_sessions: false,
    }
}

fn past(id: &str, title: Option<&str>, updated_at: Option<&str>) -> PastSession {
    PastSession {
        id: id.into(),
        title: title.map(str::to_owned),
        updated_at: updated_at.map(str::to_owned),
    }
}

#[test]
fn history_lists_other_sessions_newest_first() {
    let mut transcript = folded([SessionEvent::Ready {
        agent: None,
        session_id: "now".into(),
        restore: RestoreOutcome::Fresh,
        prompt: PromptCaps::default(),
        config: Vec::new(),
        list_sessions: true,
    }]);
    assert_eq!(transcript.history, History::Available);
    assert!(transcript.history_requested());
    assert_eq!(transcript.history, History::Loading);
    transcript.apply(SessionEvent::Sessions {
        sessions: vec![
            past("undated", None, None),
            past("old", None, Some("2026-10-01T00:00:00Z")),
            past("now", None, Some("2026-10-15T00:00:00Z")),
            past("new", None, Some("2026-10-14T00:00:00Z")),
        ],
    });
    let History::Loaded(sessions) = &transcript.history else {
        panic!("{:?}", transcript.history);
    };
    let ids: Vec<_> = sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["new", "old", "undated"]);
    transcript.apply(SessionEvent::SessionsFailed {
        message: "boom".into(),
    });
    assert_eq!(transcript.history, History::Failed("boom".into()));
}

#[rstest]
#[case::unnamed(vec![], None)]
#[case::first_prompt(vec![user_said("\n fix the build \nplease"), user_said("and the docs")], Some("fix the build"))]
#[case::named(vec![user_said("fix the build"), named(Some(" Build fix "))], Some("Build fix"))]
#[case::secretarys_prompt(vec![user_said(&ukai_domain::secretary::marked("aide", "fix #123"))], Some("fix #123"))]
#[case::heartbeats_prompt(vec![user_said(&ukai_domain::heartbeat::marked("Beat", "look around"))], Some("look around"))]
#[case::renamed(vec![named(Some("a")), named(Some("b"))], Some("b"))]
#[case::blank_name(vec![user_said("fix the build"), named(Some("  "))], Some("fix the build"))]
#[case::name_taken_back(vec![user_said("fix the build"), named(Some("a")), named(None)], Some("fix the build"))]
fn title_is_the_agents_or_the_first_prompt(
    #[case] events: Vec<SessionEvent>,
    #[case] expected: Option<&str>,
) {
    assert_eq!(folded(events).title(), expected);
}

#[test]
fn title_follows_the_prompt_the_user_sent() {
    let mut transcript = folded([ready(None, RestoreOutcome::Fresh)]);
    transcript.push_prompt("fix the build", Vec::new());
    assert_eq!(transcript.title(), Some("fix the build"));
}

fn user_said(text: &str) -> SessionEvent {
    SessionEvent::UserMessage { text: text.into() }
}

fn named(title: Option<&str>) -> SessionEvent {
    SessionEvent::Title {
        title: title.map(str::to_owned),
    }
}

#[test]
fn history_needs_the_capability() {
    let mut transcript = folded([ready(None, RestoreOutcome::Fresh)]);
    assert_eq!(transcript.history, History::Unsupported);
    assert!(!transcript.history_requested());
    assert_eq!(transcript.history, History::Unsupported);
}

#[rstest]
#[case::title(Some(" Fix the build "), Some("Fix the build"))]
#[case::blank_title(Some("  "), None)]
#[case::no_title(None, None)]
fn session_labels(#[case] title: Option<&str>, #[case] expected: Option<&str>) {
    assert_eq!(session_label(&past("abc", title, None)), expected);
}

#[rstest]
#[case::iso("2026-10-14T12:34:56Z", "2026-10-14 12:34")]
#[case::offset("2026-10-14T12:34:56.789+09:00", "2026-10-14 12:34")]
#[case::other("yesterday", "yesterday")]
#[case::cut_in_a_character("2026-10-14T12:3é", "2026-10-14T12:3é")]
fn updated_labels(#[case] updated_at: &str, #[case] expected: &str) {
    assert_eq!(updated_label(updated_at), expected);
}

#[test]
fn replayed_history_builds_turns() {
    let transcript = folded([
        SessionEvent::UserMessage { text: "q".into() },
        SessionEvent::UserMessage { text: "?".into() },
        msg("a"),
        ready(None, RestoreOutcome::Replayed),
    ]);
    assert_eq!(
        transcript.entries,
        vec![user("q?"), Entry::Agent { text: "a".into() }]
    );
}

#[test]
fn replayed_images_join_the_users_message() {
    let image = |url: &str| SessionEvent::UserImage { url: url.into() };
    let shown = |url: &str| Sent {
        name: "image".into(),
        image: Some(url.into()),
    };
    let transcript = folded([
        image("data:image/png;base64,YQ=="),
        msg("a"),
        SessionEvent::UserMessage { text: "q".into() },
        image("data:image/png;base64,Yg=="),
        ready(None, RestoreOutcome::Replayed),
    ]);
    assert_eq!(
        transcript.entries,
        vec![
            Entry::User {
                text: String::new(),
                attachments: vec![shown("data:image/png;base64,YQ==")],
            },
            Entry::Agent { text: "a".into() },
            Entry::User {
                text: "q".into(),
                attachments: vec![shown("data:image/png;base64,Yg==")],
            },
        ]
    );
}

#[rstest]
#[case::resumed(RestoreOutcome::Resumed)]
#[case::unsupported(RestoreOutcome::Unsupported)]
#[case::missing(RestoreOutcome::Missing)]
fn lossy_restores_leave_a_notice(#[case] restore: RestoreOutcome) {
    let transcript = folded([ready(None, restore)]);
    assert!(matches!(
        transcript.entries.as_slice(),
        [Entry::Notice { error: false, .. }]
    ));
}

fn user(text: &str) -> Entry {
    Entry::User {
        text: text.into(),
        attachments: Vec::new(),
    }
}

fn msg(text: &str) -> SessionEvent {
    SessionEvent::AgentMessage { text: text.into() }
}

fn tool(id: &str, status: ToolStatus) -> SessionEvent {
    SessionEvent::ToolCall {
        id: id.into(),
        title: format!("tool {id}"),
        kind: "read".into(),
        status,
        diffs: Vec::new(),
    }
}

fn plan(contents: &[&str]) -> SessionEvent {
    SessionEvent::Plan {
        entries: contents
            .iter()
            .map(|content| PlanItem {
                content: (*content).into(),
                done: false,
                active: false,
            })
            .collect(),
    }
}

#[test]
fn usage_keeps_the_latest_report() {
    let report = |used| {
        SessionEvent::Usage(Usage {
            used,
            size: 100,
            cost: None,
        })
    };
    let transcript = folded([report(10), msg("a"), report(20)]);
    assert_eq!(transcript.usage.map(|u| u.used), Some(20));
    assert_eq!(transcript.entries, vec![Entry::Agent { text: "a".into() }]);
}

#[rstest]
#[case::small(950, 1_000, None, "950 / 1k (95%)")]
#[case::thousands(53_000, 200_000, Some((0.045, "USD")), "53k / 200k (27%) · $0.04")]
#[case::fraction(1_234, 1_000_000, None, "1.2k / 1M (0%)")]
#[case::near_million(999_600, 2_000_000, None, "1M / 2M (50%)")]
#[case::other_currency(0, 0, Some((1.5, "EUR")), "0 / 0 · 1.50 EUR")]
fn usage_labels(
    #[case] used: u64,
    #[case] size: u64,
    #[case] cost: Option<(f64, &str)>,
    #[case] expected: &str,
) {
    let usage = Usage {
        used,
        size,
        cost: cost.map(|(amount, currency)| ukai_acp::Cost {
            amount,
            currency: currency.into(),
        }),
    };
    assert_eq!(usage_label(&usage), expected);
}

fn update() -> Update {
    Update {
        package: "@scope/agent".into(),
        current: "1.0.0".into(),
        latest: "1.2.0".into(),
    }
}

#[test]
fn an_offered_update_waits_until_skipped_or_closed() {
    let mut transcript = folded([SessionEvent::UpdateAvailable(update())]);
    assert_eq!(transcript.update, Some(update()));
    assert_eq!(transcript.status, Status::Connecting);
    assert_eq!(
        Alert::of(&SessionEvent::UpdateAvailable(update()), &transcript),
        Some(Alert::UpdateAvailable {
            package: "@scope/agent".into(),
            latest: "1.2.0".into(),
        })
    );
    transcript.skip_update();
    assert_eq!(transcript.update, None);

    let closed = folded([
        SessionEvent::UpdateAvailable(update()),
        SessionEvent::Closed { error: None },
    ]);
    assert_eq!(closed.update, None);
}

fn auth_required(error: Option<&str>) -> SessionEvent {
    SessionEvent::AuthRequired {
        methods: vec![ukai_acp::AuthChoice {
            id: "login".into(),
            name: "Log in".into(),
            description: None,
        }],
        error: error.map(str::to_owned),
    }
}

#[rstest]
#[case::chosen(None)]
#[case::ready(Some(ready(None, RestoreOutcome::Fresh)))]
#[case::closed(Some(SessionEvent::Closed { error: None }))]
fn a_sign_in_waits_until_chosen_ready_or_closed(#[case] then: Option<SessionEvent>) {
    let mut transcript = folded([auth_required(Some("no key set"))]);
    assert_eq!(
        transcript.sign_in.as_ref().map(|s| s.error.as_deref()),
        Some(Some("no key set"))
    );
    assert_eq!(transcript.status, Status::Connecting);
    assert_eq!(
        Alert::of(&auth_required(None), &transcript),
        Some(Alert::SignInRequired)
    );
    match then {
        Some(event) => transcript.apply(event),
        None => transcript.chose_sign_in(),
    }
    assert_eq!(transcript.sign_in, None);
}

#[test]
fn a_missed_update_is_an_error_notice() {
    let transcript = folded([
        SessionEvent::UpdateMissed(update()),
        ready(None, RestoreOutcome::Fresh),
    ]);
    assert!(matches!(
        transcript.entries.as_slice(),
        [Entry::Notice { text, error: true }] if text.contains("still 1.0.0 (latest 1.2.0)")
    ));
    assert_eq!(transcript.update, None);
    assert_eq!(transcript.status, Status::Idle);
}

#[test]
fn ready_sets_agent_and_idle() {
    let transcript = folded([ready(Some("Claude"), RestoreOutcome::Fresh)]);
    assert_eq!(transcript.agent.as_deref(), Some("Claude"));
    assert_eq!(transcript.status, Status::Idle);
}

#[test]
fn consecutive_chunks_merge_but_not_across_other_entries() {
    let transcript = folded([msg("a"), msg("b"), tool("1", ToolStatus::Pending), msg("c")]);
    assert_eq!(
        transcript.entries,
        vec![
            Entry::Agent { text: "ab".into() },
            tool_entry("1", ToolStatus::Pending, vec![]),
            Entry::Agent { text: "c".into() },
        ]
    );
}

fn tool_entry(id: &str, status: ToolStatus, children: Vec<Entry>) -> Entry {
    Entry::Tool {
        id: id.into(),
        title: format!("tool {id}"),
        kind: "read".into(),
        status,
        diffs: Vec::new(),
        children,
    }
}

fn subagent(parent: &str, event: SessionEvent) -> SessionEvent {
    SessionEvent::Subagent {
        parent: parent.into(),
        event: Box::new(event),
    }
}

#[test]
fn subagents_fold_under_the_call_that_started_them() {
    let transcript = folded([
        msg("looking"),
        tool("a", ToolStatus::InProgress),
        tool("b", ToolStatus::InProgress),
        subagent("a", msg("found ")),
        subagent("b", tool("grep", ToolStatus::InProgress)),
        subagent("a", msg("it")),
        // An update that does not name its subagent still finds its call.
        SessionEvent::ToolCallUpdate {
            id: "grep".into(),
            title: None,
            status: Some(ToolStatus::Completed),
            diffs: None,
        },
        subagent("gone", msg("orphan")),
    ]);
    assert_eq!(
        transcript.entries,
        vec![
            Entry::Agent {
                text: "looking".into()
            },
            tool_entry(
                "a",
                ToolStatus::InProgress,
                vec![Entry::Agent {
                    text: "found it".into()
                }],
            ),
            tool_entry(
                "b",
                ToolStatus::InProgress,
                vec![tool_entry("grep", ToolStatus::Completed, vec![])],
            ),
            Entry::Agent {
                text: "orphan".into()
            },
        ]
    );
}

#[rstest]
#[case::known_call(
    vec![tool("1", ToolStatus::Pending)],
    Entry::Tool { id: "1".into(), title: "renamed".into(), kind: "read".into(), status: ToolStatus::Completed, diffs: vec![diff()], children: vec![] },
)]
#[case::unknown_call(
    vec![],
    Entry::Tool { id: "1".into(), title: "renamed".into(), kind: "other".into(), status: ToolStatus::Completed, diffs: vec![diff()], children: vec![] },
)]
fn tool_updates_patch_in_place(#[case] before: Vec<SessionEvent>, #[case] expected: Entry) {
    let mut transcript = folded(before);
    transcript.apply(SessionEvent::ToolCallUpdate {
        id: "1".into(),
        title: Some("renamed".into()),
        status: Some(ToolStatus::Completed),
        diffs: Some(vec![diff()]),
    });
    assert_eq!(transcript.entries, vec![expected]);
}

fn diff() -> FileDiff {
    FileDiff {
        path: "/p/a.txt".into(),
        old_text: None,
        new_text: "a".into(),
    }
}

#[test]
fn tool_updates_without_content_keep_diffs() {
    let mut transcript = folded([SessionEvent::ToolCall {
        id: "1".into(),
        title: "edit".into(),
        kind: "edit".into(),
        status: ToolStatus::Pending,
        diffs: vec![diff()],
    }]);
    transcript.apply(SessionEvent::ToolCallUpdate {
        id: "1".into(),
        title: None,
        status: Some(ToolStatus::Completed),
        diffs: None,
    });
    assert!(matches!(
        transcript.entries.as_slice(),
        [Entry::Tool { diffs, .. }] if *diffs == vec![diff()]
    ));
}

#[rstest]
#[case::finished(SessionEvent::TurnEnded { stop_reason: "end_turn".into(), tokens: None }, Some(Alert::Finished { background: 0 }))]
#[case::refused(SessionEvent::TurnEnded { stop_reason: "refusal".into(), tokens: None }, Some(Alert::Finished { background: 0 }))]
#[case::cancelled(SessionEvent::TurnEnded { stop_reason: "cancelled".into(), tokens: None }, None)]
#[case::permission(
    SessionEvent::PermissionRequested { id: 0, tool_call: "c".into(), title: "rm".into(), kind: None, options: vec![] },
    Some(Alert::NeedsInput { title: "rm".into() }),
)]
#[case::failed(
    SessionEvent::PromptFailed { message: "boom".into() },
    Some(Alert::Failed { message: "boom".into() }),
)]
#[case::dropped(
    SessionEvent::Closed { error: Some("eof".into()) },
    Some(Alert::Failed { message: "disconnected: eof".into() }),
)]
#[case::closed_cleanly(SessionEvent::Closed { error: None }, None)]
#[case::chunk(SessionEvent::AgentMessage { text: "x".into() }, None)]
#[case::task_started(
    SessionEvent::BackgroundStarted(background("t1", BackgroundKind::Task)),
    None
)]
#[case::unknown_task_ended(SessionEvent::BackgroundEnded { id: "t1".into() }, None)]
fn alerts(#[case] event: SessionEvent, #[case] alert: Option<Alert>) {
    assert_eq!(Alert::of(&event, &Transcript::default()), alert);
}

fn background(id: &str, kind: BackgroundKind) -> Background {
    Background {
        id: id.into(),
        title: format!("title of {id}"),
        kind,
    }
}

fn ended(id: &str) -> SessionEvent {
    SessionEvent::BackgroundEnded { id: id.into() }
}

#[test]
fn keeps_what_runs_in_the_background() {
    let mut transcript = folded([
        SessionEvent::BackgroundStarted(background("t1", BackgroundKind::Task)),
        SessionEvent::BackgroundStarted(background("t2", BackgroundKind::Task)),
        SessionEvent::BackgroundStarted(background("own", BackgroundKind::Turn)),
    ]);
    let tasks = |transcript: &Transcript| -> Vec<String> {
        transcript
            .background_tasks()
            .map(|task| task.id.clone())
            .collect()
    };
    assert_eq!(tasks(&transcript), ["t1", "t2"]);
    assert!(transcript.working_unprompted());

    // Named again, it is the same one.
    let renamed = Background {
        title: "renamed".into(),
        ..background("t1", BackgroundKind::Task)
    };
    transcript.apply(SessionEvent::BackgroundStarted(renamed.clone()));
    assert_eq!(transcript.background.first(), Some(&renamed));
    assert_eq!(transcript.background.len(), 3);

    transcript.apply(ended("own"));
    transcript.apply(ended("t1"));
    transcript.apply(ended("never started"));
    assert_eq!(tasks(&transcript), ["t2"]);
    assert!(!transcript.working_unprompted());
}

#[rstest]
#[case::reconnecting(SessionEvent::Reconnecting { attempt: 1 })]
#[case::closed(SessionEvent::Closed { error: None })]
fn forgets_the_background_with_the_connection(#[case] event: SessionEvent) {
    let mut transcript = folded([SessionEvent::BackgroundStarted(background(
        "t1",
        BackgroundKind::Task,
    ))]);
    transcript.apply(event);
    assert_eq!(transcript.background, []);
}

/// A turn that ends says how much is left running, and so does a turn
/// the agent ran with no prompt; the end of a task says nothing by itself.
#[rstest]
#[case::turn_with_tasks(
    SessionEvent::TurnEnded { stop_reason: "end_turn".into(), tokens: None },
    Status::Busy,
    Some(Alert::Finished { background: 2 }),
)]
#[case::own_turn(ended("own"), Status::Idle, Some(Alert::Finished { background: 2 }))]
#[case::own_turn_under_a_prompt(ended("own"), Status::Busy, None)]
#[case::task(ended("t1"), Status::Idle, None)]
fn alerts_with_work_in_the_background(
    #[case] event: SessionEvent,
    #[case] status: Status,
    #[case] alert: Option<Alert>,
) {
    let mut transcript = folded([
        SessionEvent::BackgroundStarted(background("t1", BackgroundKind::Task)),
        SessionEvent::BackgroundStarted(background("t2", BackgroundKind::Task)),
        SessionEvent::BackgroundStarted(background("own", BackgroundKind::Turn)),
    ]);
    transcript.status = status;
    assert_eq!(Alert::of(&event, &transcript), alert);
}

#[rstest]
#[case(0, "Finished its turn")]
#[case(1, "Ended its turn; 1 background task is still running")]
#[case(3, "Ended its turn; 3 background tasks are still running")]
fn says_what_a_finished_turn_left_running(#[case] background: usize, #[case] summary: &str) {
    assert_eq!(Alert::Finished { background }.summary(), summary);
}

#[test]
fn ready_records_prompt_caps() {
    let caps = PromptCaps {
        image: true,
        embedded_context: false,
        steering: false,
    };
    let transcript = folded([SessionEvent::Ready {
        agent: None,
        session_id: "s".into(),
        restore: RestoreOutcome::Fresh,
        prompt: caps,
        config: Vec::new(),
        list_sessions: false,
    }]);
    assert_eq!(transcript.prompt_caps, caps);
}

fn effort(current: &str) -> ConfigOption {
    ConfigOption {
        id: "effort".into(),
        name: "Effort".into(),
        description: None,
        category: Some("thought_level".into()),
        value: ukai_acp::ConfigValue::Select {
            current: current.into(),
            choices: Vec::new(),
        },
    }
}

#[test]
fn config_follows_ready_and_updates_and_failures_leave_it() {
    let mut transcript = folded([SessionEvent::Ready {
        agent: None,
        session_id: "s".into(),
        restore: RestoreOutcome::Fresh,
        prompt: PromptCaps::default(),
        config: vec![effort("low")],
        list_sessions: false,
    }]);
    assert_eq!(transcript.config, [effort("low")]);
    transcript.apply(SessionEvent::ConfigChanged {
        options: vec![effort("high")],
    });
    assert_eq!(transcript.config, [effort("high")]);
    transcript.apply(SessionEvent::ConfigFailed {
        message: "no".into(),
    });
    assert_eq!(transcript.config, [effort("high")]);
    assert!(matches!(
        transcript.entries.as_slice(),
        [Entry::Notice { error: true, .. }]
    ));
    assert_eq!(transcript.status, Status::Idle);
}

fn queued(text: &str, files: &[&str]) -> Queued {
    Queued {
        text: text.into(),
        attachments: files
            .iter()
            .map(|name| {
                let link = Attachment::Link {
                    name: (*name).into(),
                    uri: format!("file:///{name}"),
                };
                ((*name).to_owned(), link)
            })
            .collect(),
    }
}

fn running() -> Transcript {
    let mut transcript = folded([ready(None, RestoreOutcome::Fresh)]);
    transcript.push_prompt("first", Vec::new());
    transcript
}

#[test]
fn queued_waits_for_the_turn_to_stop() {
    let mut transcript = running();
    transcript.apply(SessionEvent::PermissionRequested {
        id: 1,
        tool_call: "c".into(),
        title: "write".into(),
        kind: None,
        options: Vec::new(),
    });
    transcript.queue(queued("instead", &[]));
    assert!(!transcript.awaiting_permission());
    assert_eq!(transcript.take_queued(), None);

    transcript.apply(SessionEvent::TurnEnded {
        stop_reason: "cancelled".into(),
        tokens: None,
    });
    assert_eq!(transcript.take_queued(), Some(queued("instead", &[])));
    assert_eq!(transcript.take_queued(), None);
}

#[rstest]
#[case::both(queued("a", &["x"]), queued("b", &["y"]), queued("a\n\nb", &["x", "y"]))]
#[case::first_empty(queued("", &["x"]), queued("b", &[]), queued("b", &["x"]))]
#[case::second_empty(queued("a", &[]), queued("", &["y"]), queued("a", &["y"]))]
fn queued_before_the_stop_join(
    #[case] first: Queued,
    #[case] second: Queued,
    #[case] joined: Queued,
) {
    let mut transcript = running();
    transcript.queue(first);
    transcript.queue(second);
    transcript.apply(SessionEvent::PromptFailed {
        message: "boom".into(),
    });
    assert_eq!(transcript.take_queued(), Some(joined));
}

#[test]
fn queued_is_handed_back_when_the_session_closes() {
    let mut transcript = running();
    transcript.queue(queued("instead", &["x"]));
    transcript.apply(SessionEvent::Closed { error: None });
    let queued = transcript.take_queued();
    assert_eq!(
        queued.as_ref().map(Queued::shown),
        Some(vec![Sent {
            name: "x".into(),
            image: None
        }])
    );
    assert_eq!(queued.map(|q| q.prompt().text).as_deref(), Some("instead"));
}

#[test]
fn commands_are_replaced_without_entries() {
    let command = |name: &str| SlashCommand {
        name: name.into(),
        description: String::new(),
        hint: None,
    };
    let transcript = folded([
        SessionEvent::Commands {
            commands: vec![command("a"), command("b")],
        },
        SessionEvent::Commands {
            commands: vec![command("c")],
        },
    ]);
    assert_eq!(transcript.commands, vec![command("c")]);
    assert!(transcript.entries.is_empty());
}

#[test]
fn plan_is_replaced_within_a_turn_and_new_per_turn() {
    let mut transcript = folded([plan(&["a"]), msg("x"), plan(&["a", "b"])]);
    assert_eq!(transcript.entries.len(), 2);
    assert!(matches!(&transcript.entries[0], Entry::Plan { items } if items.len() == 2));

    transcript.push_prompt("next", Vec::new());
    transcript.apply(plan(&["c"]));
    assert_eq!(transcript.entries.len(), 4);
}

#[test]
fn prompt_and_turn_end_toggle_busy() {
    let mut transcript = folded([ready(None, RestoreOutcome::Fresh)]);
    let image = Attachment::Image {
        mime_type: "image/png".into(),
        data: b"hi".to_vec(),
    };
    let sent = Sent::new("a.png", &image);
    assert_eq!(sent.image.as_deref(), Some("data:image/png;base64,aGk="));
    transcript.push_prompt("hi", vec![sent.clone()]);
    assert_eq!(transcript.status, Status::Busy);
    transcript.apply(SessionEvent::TurnEnded {
        stop_reason: "end_turn".into(),
        tokens: None,
    });
    assert_eq!(transcript.status, Status::Idle);
    assert_eq!(
        transcript.entries,
        vec![Entry::User {
            text: "hi".into(),
            attachments: vec![sent]
        }]
    );
}

#[rstest]
#[case::cancelled(
    SessionEvent::TurnEnded { stop_reason: "cancelled".into(), tokens: None },
    Entry::Notice { text: "turn ended: cancelled".into(), error: false },
    Status::Idle,
)]
#[case::failed(
    SessionEvent::PromptFailed { message: "auth required".into() },
    Entry::Notice { text: "auth required".into(), error: true },
    Status::Idle,
)]
#[case::closed(
    SessionEvent::Closed { error: Some("eof".into()) },
    Entry::Notice { text: "disconnected: eof".into(), error: true },
    Status::Closed { error: Some("eof".into()) },
)]
fn abnormal_endings_leave_a_notice(
    #[case] event: SessionEvent,
    #[case] notice: Entry,
    #[case] status: Status,
) {
    let mut transcript = Transcript::default();
    transcript.push_prompt("hi", Vec::new());
    transcript.apply(event);
    assert_eq!(transcript.entries.last(), Some(&notice));
    assert_eq!(transcript.status, status);
}

#[test]
fn permissions_are_answered_individually_or_by_cancel() {
    let request = |id| SessionEvent::PermissionRequested {
        id,
        tool_call: "c".into(),
        title: "t".into(),
        kind: None,
        options: vec![],
    };
    let mut transcript = folded([request(0), request(1), request(2)]);
    assert!(transcript.awaiting_permission());
    transcript.answer_permission(1, "Allow");
    assert!(transcript.awaiting_permission());
    transcript.cancel();
    assert!(!transcript.awaiting_permission());
    let answers: Vec<_> = transcript
        .entries
        .iter()
        .map(|entry| match entry {
            Entry::Permission { answer, .. } => answer.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(
        answers,
        [Some("cancelled"), Some("Allow"), Some("cancelled")]
    );
}

#[test]
fn finished_commands_go_with_the_next_prompt_once() {
    let ran = |text: &str| CommandOutput {
        exit_code: Some(0),
        output: text.into(),
        ..CommandOutput::default()
    };
    let mut transcript = Transcript::default();
    let old = transcript.start_shell("ls");
    transcript.finish_shell(old, Ok(ran("a")));
    transcript.push_prompt("look", Vec::new());
    let done = transcript.start_shell("cat a");
    let failed = transcript.start_shell("nope");
    let running = transcript.start_shell("sleep 9");
    transcript.finish_shell(done, Ok(ran("hello")));
    transcript.finish_shell(failed, Err("no workspace".into()));
    let unsent: Vec<(&str, &str)> = transcript
        .unsent_shell()
        .into_iter()
        .map(|(command, output)| (command, output.output.as_str()))
        .collect();
    assert_eq!(unsent, [("cat a", "hello")]);
    transcript.push_prompt("and now", Vec::new());
    assert!(transcript.unsent_shell().is_empty());
    // One that was still running then goes with the prompt after it ends.
    transcript.finish_shell(running, Ok(ran("woke")));
    let unsent: Vec<&str> = transcript
        .unsent_shell()
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(unsent, ["sleep 9"]);
}

/// A file attached as `name`, as a message shows it.
fn file(name: &str) -> Sent {
    Sent {
        name: name.into(),
        image: None,
    }
}

fn prompted(text: &str, attachments: &[&str]) -> Entry {
    Entry::User {
        text: text.into(),
        attachments: attachments.iter().copied().map(file).collect(),
    }
}

fn agent(text: &str) -> Entry {
    Entry::Agent { text: text.into() }
}

fn said(text: &str) -> SessionEvent {
    SessionEvent::AgentMessage { text: text.into() }
}

fn asked(id: PermissionId) -> SessionEvent {
    SessionEvent::PermissionRequested {
        id,
        tool_call: "call".into(),
        title: "write".into(),
        kind: None,
        options: Vec::new(),
    }
}

/// A session that ran `!ls`, then a prompt with an attachment that the
/// agent began answering.
fn mid_turn() -> Transcript {
    let mut transcript = folded([ready(None, RestoreOutcome::Fresh)]);
    let shell = transcript.start_shell("ls");
    transcript.finish_shell(shell, Err("no such command".into()));
    transcript.push_prompt("slow", vec![file("a.png")]);
    transcript.apply(said("part 1"));
    transcript
}

#[test]
fn a_reconnect_shows_the_replay_once_without_losing_what_only_the_client_knew() {
    let mut transcript = mid_turn();
    let shown = transcript.entries.clone();
    transcript.apply(SessionEvent::Reconnecting { attempt: 1 });
    for event in [
        SessionEvent::UserMessage {
            text: "slow".into(),
        },
        // The replay has the image, without the name it was sent under.
        SessionEvent::UserImage {
            url: "data:image/png;base64,aGk=".into(),
        },
        said("part 1"),
        said(", part 2"),
    ] {
        transcript.apply(event);
    }
    // The replay waits for the session to be back; the old history stays up.
    assert_eq!(transcript.entries, shown);
    assert_eq!(transcript.status, Status::Busy);
    assert_eq!(
        transcript.connection,
        Connection::Reconnecting { attempt: 1 }
    );

    transcript.apply(ready(None, RestoreOutcome::Replayed));
    transcript.apply(SessionEvent::TurnRunning);
    assert_eq!(
        transcript.entries,
        vec![
            shown[0].clone(),
            prompted("slow", &["a.png"]),
            agent("part 1, part 2"),
        ]
    );
    assert_eq!(transcript.status, Status::Busy);
    assert_eq!(transcript.connection, Connection::Connected);
    transcript.apply(SessionEvent::TurnEnded {
        stop_reason: "end_turn".into(),
        tokens: None,
    });
    assert_eq!(transcript.status, Status::Idle);
}

#[test]
fn a_turn_that_ended_while_away_is_idle_after_the_reconnect() {
    let mut transcript = mid_turn();
    for event in [
        SessionEvent::Reconnecting { attempt: 1 },
        SessionEvent::UserMessage {
            text: "slow".into(),
        },
        said("part 1, done"),
        ready(None, RestoreOutcome::Replayed),
    ] {
        transcript.apply(event);
    }
    assert_eq!(transcript.status, Status::Idle);
    assert_eq!(transcript.entries.last(), Some(&agent("part 1, done")));
}

#[test]
fn a_prompt_while_detached_goes_after_the_replay() {
    let mut transcript = folded([ready(None, RestoreOutcome::Fresh)]);
    transcript.push_prompt("hello", Vec::new());
    transcript.apply(said("hi"));
    transcript.apply(SessionEvent::TurnEnded {
        stop_reason: "end_turn".into(),
        tokens: None,
    });
    transcript.apply(SessionEvent::Detached);
    // Detached is no state for the user to act on.
    assert_eq!(transcript.status, Status::Idle);
    assert_eq!(transcript.connection, Connection::Detached);

    transcript.push_prompt("again", Vec::new());
    for event in [
        SessionEvent::Reconnecting { attempt: 1 },
        SessionEvent::UserMessage {
            text: "hello".into(),
        },
        said("hi"),
        ready(None, RestoreOutcome::Replayed),
    ] {
        transcript.apply(event);
    }
    assert_eq!(
        transcript.entries,
        vec![prompted("hello", &[]), agent("hi"), prompted("again", &[])]
    );
    // The prompt goes out now, so its turn is on.
    assert_eq!(transcript.status, Status::Busy);
    transcript.apply(said("ok"));
    assert_eq!(transcript.entries.last(), Some(&agent("ok")));
}

#[test]
fn a_prompt_the_replay_lacks_was_lost() {
    let mut transcript = folded([ready(None, RestoreOutcome::Fresh)]);
    transcript.push_prompt("hello", Vec::new());
    transcript.apply(SessionEvent::Reconnecting { attempt: 1 });
    transcript.apply(ready(None, RestoreOutcome::Replayed));
    assert!(matches!(
        transcript.entries.as_slice(),
        [Entry::User { .. }, Entry::Notice { error: true, .. }]
    ));
    assert_eq!(transcript.status, Status::Idle);
}

#[test]
fn a_permission_request_is_asked_again_over_the_new_connection() {
    let mut transcript = mid_turn();
    transcript.apply(asked(0));
    transcript.apply(asked(1));
    transcript.answer_permission(0, "Allow");
    for event in [
        SessionEvent::Reconnecting { attempt: 1 },
        SessionEvent::UserMessage {
            text: "slow".into(),
        },
        said("part 1"),
        asked(2),
        ready(None, RestoreOutcome::Replayed),
    ] {
        transcript.apply(event);
    }
    let permissions: Vec<(PermissionId, Option<&str>)> = transcript
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Permission { id, answer, .. } => Some((*id, answer.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(permissions, [(2, None), (0, Some("Allow"))]);
    assert!(transcript.awaiting_permission());
}

#[test]
fn a_request_takes_its_kind_from_the_call_it_asks_about() {
    let call = |id: &str, kind: &str| SessionEvent::ToolCall {
        id: id.into(),
        title: id.into(),
        kind: kind.into(),
        status: ToolStatus::Pending,
        diffs: Vec::new(),
    };
    let request = |id, tool_call: &str, kind: Option<&str>| SessionEvent::PermissionRequested {
        id,
        tool_call: tool_call.into(),
        title: "t".into(),
        kind: kind.map(str::to_owned),
        options: Vec::new(),
    };
    let transcript = folded([
        call("task", "think"),
        subagent("task", call("ls", "execute")),
        request(0, "ls", None),
        request(1, "ls", Some("read")),
        request(2, "unknown", None),
    ]);
    assert_eq!(transcript.tool_kind("task"), Some("think"));
    let kinds: Vec<Option<&str>> = transcript
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Permission { kind, .. } => Some(kind.as_deref()),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, [Some("execute"), Some("read"), None]);
}

#[rstest]
#[case::configured(Origin::Config, "Allow (by a configured rule)", false)]
#[case::saved(
    Origin::Saved(Saved { agent: "claude".into(), tool_kind: None, title: Some("write".into()) }),
    "Allow (always allowed)",
    true,
)]
fn a_rule_answers_a_request_also_while_reconnecting(
    #[case] origin: Origin,
    #[case] label: &str,
    #[case] remembered: bool,
) {
    let answer = Answer {
        option: PermissionChoice {
            id: "allow".into(),
            name: "Allow".into(),
            kind: "allow_once".into(),
        },
        origin,
    };
    let mut transcript = mid_turn();
    transcript.apply(asked(0));
    transcript.answer_permission_by(0, &answer);
    transcript.apply(SessionEvent::Reconnecting { attempt: 1 });
    transcript.apply(asked(1));
    transcript.answer_permission_by(1, &answer);
    assert!(!transcript.awaiting_permission());
    transcript.apply(ready(None, RestoreOutcome::Replayed));
    let answers: Vec<(Option<&str>, bool)> = transcript
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Permission { answer, rule, .. } => Some((answer.as_deref(), rule.is_some())),
            _ => None,
        })
        .collect();
    assert_eq!(answers, [(Some(label), remembered); 2]);
}

#[rstest]
#[case::resumed(RestoreOutcome::Resumed)]
#[case::missing(RestoreOutcome::Missing)]
fn a_reconnect_without_a_replay_keeps_what_is_shown(#[case] restore: RestoreOutcome) {
    let mut transcript = mid_turn();
    transcript.apply(asked(0));
    let mut shown = transcript.entries.clone();
    shown.pop();
    transcript.apply(SessionEvent::Reconnecting { attempt: 2 });
    transcript.apply(ready(None, restore));
    assert_eq!(transcript.entries[..shown.len()], shown[..]);
    assert!(matches!(
        transcript.entries[shown.len()..],
        [Entry::Notice { error: false, .. }]
    ));
}

#[test]
fn reconnecting_is_quiet_until_it_gives_up() {
    let mut transcript = mid_turn();
    let shown = transcript.entries.clone();
    for event in [
        SessionEvent::Reconnecting { attempt: 1 },
        SessionEvent::Preparing {
            message: "Starting the workspace".into(),
        },
        SessionEvent::UserMessage {
            text: "slow".into(),
        },
        SessionEvent::Reconnecting { attempt: 2 },
    ] {
        assert_eq!(Alert::of(&event, &transcript), None);
        transcript.apply(event);
    }
    assert_eq!(transcript.entries, shown);
    transcript.apply(SessionEvent::Closed {
        error: Some("could not reconnect".into()),
    });
    assert_eq!(
        transcript.status,
        Status::Closed {
            error: Some("could not reconnect".into())
        }
    );
    assert_eq!(transcript.connection, Connection::Connected);
    assert_eq!(transcript.entries.len(), shown.len() + 1);
}
