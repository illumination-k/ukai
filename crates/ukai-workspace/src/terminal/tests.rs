use std::time::Duration;

use rstest::rstest;
use ukai_domain::terminal::Control;

use super::*;

/// How long a test waits on a shell.
#[cfg(unix)]
const WAIT: Duration = Duration::from_secs(20);

/// Read events until one satisfies `done`, collecting the output on the way.
#[cfg(unix)]
async fn read_until(
    events: &mut mpsc::UnboundedReceiver<TerminalEvent>,
    output: &mut Vec<u8>,
    mut done: impl FnMut(&TerminalEvent, &[u8]) -> bool,
) -> TerminalEvent {
    let reading = async {
        loop {
            let Some(event) = events.recv().await else {
                panic!("the terminal ended without saying so");
            };
            if let TerminalEvent::Output(bytes) = &event {
                output.extend_from_slice(bytes);
            }
            if done(&event, output) {
                return event;
            }
        }
    };
    tokio::time::timeout(WAIT, reading)
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out; output so far: {}",
                String::from_utf8_lossy(output)
            )
        })
}

#[cfg(unix)]
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[rstest]
#[case::kept(Size { cols: 120, rows: 40 }, Size { cols: 120, rows: 40 })]
#[case::empty(Size { cols: 0, rows: 0 }, Size { cols: 1, rows: 1 })]
#[case::huge(Size { cols: u16::MAX, rows: u16::MAX }, Size { cols: 1000, rows: 500 })]
fn sizes_are_clamped(#[case] asked: Size, #[case] kept: Size) {
    assert_eq!(asked.clamped(), kept);
}

#[rstest]
#[case::resize(Control::Resize(Size { cols: 100, rows: 30 }), r#"{"resize":{"cols":100,"rows":30}}"#)]
#[case::exit(Control::Exit { code: Some(3) }, r#"{"exit":{"code":3}}"#)]
#[case::killed(Control::Exit { code: None }, r#"{"exit":{"code":null}}"#)]
fn control_messages_round_trip(#[case] control: Control, #[case] json: &str) {
    assert_eq!(serde_json::to_string(&control).ok().as_deref(), Some(json));
    assert_eq!(serde_json::from_str::<Control>(json).ok(), Some(control));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_local_shell_runs_in_the_root_and_exits() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    std::fs::write(dir.path().join("marker-file"), b"").unwrap_or_else(|e| panic!("write: {e}"));
    let (terminal, mut events) = open(dir.path().to_owned(), Size::default());
    // The shell's own startup may print anything; what matters is the
    // command's answer, which the echoed command line cannot contain.
    terminal.write(b"ls; echo \"sum-$((40 + 2))\"\n".to_vec());
    let mut output = Vec::new();
    read_until(&mut events, &mut output, |_, output| {
        contains(output, b"sum-42")
    })
    .await;
    assert!(
        contains(&output, b"marker-file"),
        "{}",
        String::from_utf8_lossy(&output)
    );
    terminal.resize(Size {
        cols: 100,
        rows: 30,
    });
    terminal.write(b"exit 3\n".to_vec());
    let end = read_until(&mut events, &mut output, |event, _| {
        !matches!(event, TerminalEvent::Output(_))
    })
    .await;
    assert_eq!(end, TerminalEvent::Exited(Some(3)));
}
