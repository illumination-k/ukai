//! A shell in the checkout an agent works in, for the terminal pane.
//!
//! ACP's `terminal/*` goes the other way (the agent asks the client to run
//! something), so ukai opens the user's own shell itself, as it runs `!`
//! commands ([`crate::checkout`]): [`open`] runs it here, on a
//! pseudo-terminal. The app does so for a local agent's project root, and
//! the relay in a gateway agent's pod for its workspace, whose terminal the
//! app reaches through the gateway (`ukai_gateway_client::terminal`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use tokio::sync::mpsc;
use ukai_domain::terminal::Size;

/// Bytes read from the terminal at a time.
const CHUNK: usize = 16 * 1024;

/// What a terminal does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// Bytes for the screen.
    Output(Vec<u8>),
    /// The shell exited; nothing follows.
    Exited(Option<i32>),
    /// The terminal could not start or was cut off; nothing follows.
    Failed(String),
}

/// What a [`Terminal`] sends to whatever carries its shell.
pub enum Input {
    Bytes(Vec<u8>),
    /// Clamped ([`Size::clamped`]).
    Resize(Size),
}

/// The keyboard end of an open terminal. Dropping it ends the shell (a
/// local one is hung up on; a workspace's is closed, which the relay does
/// the same with).
#[derive(Debug, Clone)]
pub struct Terminal {
    input: mpsc::UnboundedSender<Input>,
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => write!(f, "Bytes({})", bytes.len()),
            Self::Resize(size) => write!(f, "Resize({size:?})"),
        }
    }
}

impl Terminal {
    /// A terminal whose input arrives on the receiver, for a shell carried
    /// elsewhere than [`open`] runs it.
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<Input>) {
        let (input, received) = mpsc::unbounded_channel();
        (Self { input }, received)
    }

    /// Type `bytes` into the terminal.
    pub fn write(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Bytes(bytes));
    }

    pub fn resize(&self, size: Size) {
        let _ = self.input.send(Input::Resize(size.clamped()));
    }
}

/// Start a shell in `root` on this machine, `size` large. Its output, and
/// how it ends, arrive on the receiver; the [`Terminal`] types into it.
pub fn open(root: PathBuf, size: Size) -> (Terminal, mpsc::UnboundedReceiver<TerminalEvent>) {
    let (terminal, input) = Terminal::channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    let size = size.clamped();
    tokio::spawn(async move {
        if let Some(end) = run_local(&root, size, input, &events).await {
            let _ = events.send(end);
        }
    });
    (terminal, events_rx)
}

/// The user's shell, as a login shell, in `root`.
fn pty(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn shell(root: &Path) -> CommandBuilder {
    let mut command = CommandBuilder::new_default_prog();
    command.cwd(root);
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "ukai");
    command
}

/// Run a shell on a pseudo-terminal here until it exits or the [`Terminal`]
/// is dropped. The pty's ends block, so each has a thread of its own.
async fn run_local(
    root: &Path,
    size: Size,
    mut input: mpsc::UnboundedReceiver<Input>,
    events: &mpsc::UnboundedSender<TerminalEvent>,
) -> Option<TerminalEvent> {
    let pair = match native_pty_system().openpty(pty(size)) {
        Ok(pair) => pair,
        Err(error) => {
            return Some(TerminalEvent::Failed(format!(
                "cannot open a terminal: {error}"
            )));
        }
    };
    let mut child = match pair.slave.spawn_command(shell(root)) {
        Ok(child) => child,
        Err(error) => {
            return Some(TerminalEvent::Failed(format!(
                "cannot start a shell: {error}"
            )));
        }
    };
    // Only the shell holds the terminal's end now, so the output ends with it.
    drop(pair.slave);
    let master = pair.master;
    let (mut reader, mut writer) = match (master.try_clone_reader(), master.take_writer()) {
        (Ok(reader), Ok(writer)) => (reader, writer),
        (Err(error), _) | (_, Err(error)) => {
            let _ = child.kill();
            return Some(TerminalEvent::Failed(format!(
                "cannot use the terminal: {error}"
            )));
        }
    };
    let mut killer = child.clone_killer();
    let (output_tx, mut output) = mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; CHUNK];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let Some(read) = buffer.get(..read) else {
                        break;
                    };
                    if output_tx.send(read.to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let (keys, typed) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        for bytes in typed {
            if writer
                .write_all(&bytes)
                .and_then(|()| writer.flush())
                .is_err()
            {
                break;
            }
        }
    });
    let exit = tokio::task::spawn_blocking(move || child.wait());
    loop {
        tokio::select! {
            command = input.recv() => match command {
                Some(Input::Bytes(bytes)) => {
                    let _ = keys.send(bytes);
                }
                Some(Input::Resize(size)) => {
                    if let Err(error) = master.resize(pty(size)) {
                        tracing::debug!(%error, "cannot resize a terminal");
                    }
                }
                None => {
                    // No one is looking: hang up.
                    let _ = killer.kill();
                    return None;
                }
            },
            bytes = output.recv() => match bytes {
                Some(bytes) => {
                    if events.send(TerminalEvent::Output(bytes)).is_err() {
                        let _ = killer.kill();
                        return None;
                    }
                }
                None => break,
            },
        }
    }
    let code = exit
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|status| i32::try_from(status.exit_code()).ok());
    Some(TerminalEvent::Exited(code))
}

#[cfg(test)]
mod tests;
