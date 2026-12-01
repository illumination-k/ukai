//! What goes over a terminal's WebSocket besides the shell's bytes. Binary
//! frames are the terminal's bytes both ways, and text frames are
//! [`Control`] messages: the client resizes the terminal, and the server
//! says the shell exited before it closes. The size it starts with is in
//! the query (`?cols=&rows=`). Running the shell is
//! `ukai_workspace::terminal`'s, and reaching a pod's
//! `ukai_gateway_client::terminal`'s.

use serde::{Deserialize, Serialize};

/// Suffix of an agent's ACP endpoint (and the relay's path) that upgrades to
/// a WebSocket carrying a shell in the workspace's checkout.
pub const TERMINAL_PATH: &str = "/terminal";

/// A terminal's size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Default for Size {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

impl Size {
    /// The size kept within what a terminal can be: at least one cell, and
    /// not so large that a bad request costs the shell its memory.
    pub fn clamped(self) -> Self {
        Self {
            cols: self.cols.clamp(1, 1000),
            rows: self.rows.clamp(1, 500),
        }
    }
}

/// A text frame on a terminal's WebSocket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    /// From the client: the terminal is now this size.
    Resize(Size),
    /// From the server: the shell exited, with this code when it has one.
    Exit { code: Option<i32> },
}
