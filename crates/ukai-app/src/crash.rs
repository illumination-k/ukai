//! What a panic leaves behind: `crash.log` in the state directory, beside
//! `state.json`. Opened from the Finder, the app's stderr goes nowhere, so
//! without it a panic's message and place are lost. ukai's own code does
//! not panic (`clippy::panic` and the rest are denied), but a dependency
//! can.
//!
//! The record holds what the panic says, where, on which thread, and when,
//! and a backtrace (addresses only in a release build, whose symbols are
//! stripped). A panic message is text the code chose to format; like the
//! logs, it must never carry a credential.

use std::backtrace::Backtrace;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};

/// The log, in the state directory.
pub const FILE_NAME: &str = "crash.log";

/// Past this size, the log moves to `crash.log.1` (replacing an older one)
/// before the next record, so it never grows without bound.
const MAX_BYTES: u64 = 1024 * 1024;

/// Record every panic in `dir`'s [`FILE_NAME`] before the default hook
/// writes it to stderr as usual. Without a state directory, only stderr.
pub fn install(dir: Option<PathBuf>) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = &dir {
            let thread = std::thread::current();
            let record = record(
                &now(),
                thread.name().unwrap_or("unnamed"),
                info,
                &Backtrace::force_capture().to_string(),
            );
            if let Err(error) = append(dir, &record) {
                tracing::warn!(%error, "cannot write the crash log");
            }
        }
        default(info);
    }));
}

fn now() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

/// What a panic's payload says: the text of `panic!` and of the standard
/// library's own panics.
fn message(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(a panic payload that is not text)".to_owned())
}

fn record(at: &str, thread: &str, info: &PanicHookInfo<'_>, backtrace: &str) -> String {
    let location = info.location().map_or_else(
        || "an unknown place".to_owned(),
        |location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        },
    );
    entry(at, thread, &location, &message(info), backtrace)
}

/// One record, in the order a reader wants it: when, where, what, then how
/// it got there.
fn entry(at: &str, thread: &str, location: &str, message: &str, backtrace: &str) -> String {
    format!(
        "=== {at} ukai {version} panicked on thread '{thread}' at {location}\n{message}\n\n{backtrace}\n",
        version = env!("CARGO_PKG_VERSION"),
        backtrace = backtrace.trim_end(),
    )
}

/// Add `record` to the log in `dir`, moving a full log aside first.
fn append(dir: &Path, record: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let file = dir.join(FILE_NAME);
    if fs::metadata(&file).is_ok_and(|meta| meta.len() > MAX_BYTES) {
        fs::rename(&file, dir.join(format!("{FILE_NAME}.1")))?;
    }
    let mut log = OpenOptions::new().create(true).append(true).open(&file)?;
    log.write_all(record.as_bytes())?;
    log.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_says_when_where_and_what() {
        let text = entry(
            "2026-11-29T04:49:21Z",
            "main",
            "crates/ukai-app/src/layout.rs:12:5",
            "index out of bounds",
            "   0: frame\n\n",
        );
        assert_eq!(
            text,
            format!(
                "=== 2026-11-29T04:49:21Z ukai {} panicked on thread 'main' at crates/ukai-app/src/layout.rs:12:5\nindex out of bounds\n\n   0: frame\n",
                env!("CARGO_PKG_VERSION")
            )
        );
    }

    #[test]
    fn records_are_appended() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        append(dir.path(), "one\n")?;
        append(dir.path(), "two\n")?;
        assert_eq!(
            fs::read_to_string(dir.path().join(FILE_NAME))?,
            "one\ntwo\n"
        );
        Ok(())
    }

    #[test]
    fn a_full_log_moves_aside() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let full = "x".repeat(usize::try_from(MAX_BYTES + 1).unwrap_or(usize::MAX));
        fs::write(dir.path().join(FILE_NAME), &full)?;
        append(dir.path(), "next\n")?;
        assert_eq!(fs::read_to_string(dir.path().join(FILE_NAME))?, "next\n");
        assert_eq!(
            fs::read_to_string(dir.path().join(format!("{FILE_NAME}.1")))?.len(),
            full.len()
        );
        Ok(())
    }

    // nextest runs each test in a process of its own, so the global hook
    // reaches no other test.
    #[test]
    fn a_panic_is_recorded_with_its_place() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        install(Some(dir.path().to_owned()));
        let joined = std::thread::Builder::new()
            .name("worker".into())
            .spawn(|| panic!("boom {}", 7))?
            .join();
        assert!(joined.is_err());
        let log = fs::read_to_string(dir.path().join(FILE_NAME))?;
        assert!(
            log.contains("panicked on thread 'worker' at crates/ukai-app/src/crash.rs:"),
            "{log}"
        );
        assert!(log.contains("\nboom 7\n"), "{log}");
        Ok(())
    }

    #[test]
    fn creates_the_state_directory() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let nested = dir.path().join("state/ukai");
        append(&nested, "one\n")?;
        assert!(nested.join(FILE_NAME).is_file());
        Ok(())
    }
}
