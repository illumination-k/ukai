//! The checkout an agent works in, as the user reaches it: what a relay
//! answers about its files, a command run in it, and its changes. Doing
//! those is `ukai_workspace::checkout`'s, and reaching a pod's through the
//! gateway `ukai_gateway_client::checkout`'s.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use ukai_proto::gateway::v1 as gw;

use crate::mirror::mirror;
use crate::review::Review;

/// Where a relay lists its checkout's files (JSON, for the gateway).
pub const FILES_PATH: &str = "/files";

/// Where a relay runs a command in its checkout: a [`RunRequest`] posted as
/// JSON, answered with [`CommandOutput`].
pub const RUN_PATH: &str = "/run";

/// Where a relay diffs its checkout: `GET`, with `?base=` a [`DiffBase`],
/// answered with a [`CheckoutDiff`].
pub const DIFF_PATH: &str = "/diff";

/// Path a relay takes a file the user attached to a prompt at: `POST` with
/// the file as the body and its name as `?name=`, answered with
/// [`Uploaded`].
pub const UPLOAD_PATH: &str = "/upload";

/// Largest file uploaded to a workspace.
pub const MAX_UPLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Files a listing carries at most.
pub const MAX_FILES: usize = 20_000;

/// Bytes of patch a diff carries at most: well within a gRPC message.
pub const MAX_PATCH: usize = 2 * 1024 * 1024;

/// Bytes of output kept, from the end.
pub const MAX_OUTPUT: usize = 64 * 1024;

/// How long a command may run before it is stopped.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(120);

/// The files of a checkout.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileListing {
    /// The checkout's absolute path, which `file://` URIs of its files
    /// start with.
    pub root: String,
    /// Paths relative to `root`, `/`-separated, in order; what the
    /// checkout's ignore files exclude is left out.
    pub files: Vec<String>,
    /// There were more than [`MAX_FILES`].
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRequest {
    pub command: String,
}

/// What a command printed, and how it ended.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    /// `None` when it did not exit by itself: a signal, or the timeout.
    pub exit_code: Option<i32>,
    /// Standard output and error as they came; the last [`MAX_OUTPUT`]
    /// bytes when there was more.
    pub output: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub timed_out: bool,
}

/// `?name=` of [`UPLOAD_PATH`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadQuery {
    pub name: String,
}

/// Where an uploaded file was put.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uploaded {
    /// Its absolute path, where the agent reads it.
    pub path: String,
}

/// What a diff is taken from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffBase {
    /// Where the branch left the default branch: its commits and what is
    /// not committed yet, since an agent commits as it goes.
    #[default]
    Branch,
    /// `HEAD`: what is not committed yet.
    Uncommitted,
}

/// `?base=` of [`DIFF_PATH`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffQuery {
    #[serde(default)]
    pub base: DiffBase,
}

/// A checkout's changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutDiff {
    /// What the patch is taken from, as the user reads it: `origin/main @
    /// 1a2b3c4d`, or `HEAD @ 1a2b3c4d`, and why when it is not what was asked.
    pub base: String,
    /// `git diff` from the base to the working tree, with untracked files
    /// as added ones; see `ukai_core::diff` for reading it.
    pub patch: String,
    /// The patch was cut at [`MAX_PATCH`], or there were more untracked files
    /// than a diff shows.
    #[serde(default)]
    pub truncated: bool,
    /// What the agent says of these changes, when it has said anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
}

mirror!(
    FileListing,
    gw::FileListing {
        root,
        files,
        truncated
    }
);

impl From<DiffBase> for gw::DiffBase {
    fn from(base: DiffBase) -> Self {
        match base {
            DiffBase::Branch => Self::Branch,
            DiffBase::Uncommitted => Self::Uncommitted,
        }
    }
}

impl From<gw::DiffBase> for DiffBase {
    fn from(base: gw::DiffBase) -> Self {
        match base {
            gw::DiffBase::Branch => Self::Branch,
            gw::DiffBase::Uncommitted => Self::Uncommitted,
        }
    }
}

mirror!(
    CheckoutDiff,
    gw::CheckoutDiff {
        base,
        patch,
        truncated,
        review: option
    }
);

mirror!(
    CommandOutput,
    gw::CommandOutput {
        exit_code,
        output,
        truncated,
        timed_out
    }
);
