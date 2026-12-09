//! One error type for everything this crate does with a client. Variants are codes, not
//! sentences: the caller decides how to word them for a person.

use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ClientError {
    /// The client's program was not found on this machine.
    #[error("client program not installed: {program}")]
    NotInstalled { program: String },
    /// This client has no implementation for the requested capability.
    #[error("client {client} does not support {what}")]
    Unsupported { client: String, what: &'static str },
    /// The client may only be used for this when the person opted in.
    #[error("client {client} needs the person's opt-in for {what}")]
    OptInRequired { client: String, what: &'static str },
    /// The prompt is too long to pass on a command line.
    #[error("prompt too long for a command line: {len} bytes")]
    PromptTooLong { len: usize },
    /// The child process could not be started.
    #[error("could not start {program}: {reason}")]
    Spawn { program: String, reason: String },
    /// The child process ran past its deadline and was stopped.
    #[error("timed out after {secs} s")]
    Timeout { secs: u64 },
    /// The child process exited unsuccessfully.
    #[error("exited with {code:?}: {stderr_tail}")]
    Exit {
        code: Option<i32>,
        stderr_tail: String,
    },
    /// The client reported that it is not logged in.
    #[error("client {client} is not logged in")]
    NeedsLogin { client: String },
    /// The client ran but its output did not contain what was asked for.
    #[error("unexpected client output: {0}")]
    BadOutput(String),
    /// The client ran and said in its own output that the request failed (a quota, a
    /// refused request, a service error), so there is no answer to read. Unlike
    /// [`Self::BadOutput`] the trouble is the client's, not the prompt's.
    #[error("the client reported a failure: {0}")]
    Reported(String),
    /// A hook payload could not be read.
    #[error("unreadable hook payload: {0}")]
    BadPayload(String),
    /// An existing config file is not in a shape FULI can merge into.
    #[error("cannot read config {path}: {reason}")]
    InvalidConfig { path: PathBuf, reason: String },
    /// A file at a path FULI wants to own belongs to someone else; it is left alone.
    #[error("{path} was not written by FULI; left untouched")]
    ForeignFile { path: PathBuf },
    /// A file changed between preview and apply (or apply and undo); nothing was written.
    #[error("{path} changed since it was planned; nothing written")]
    Conflict { path: PathBuf },
    /// A file system operation failed.
    #[error("{op} {path}: {reason}")]
    Io {
        op: &'static str,
        path: PathBuf,
        reason: String,
    },
    /// A command FULI runs as part of setup failed.
    #[error("setup command failed: {command}: {reason}")]
    Command { command: String, reason: String },
}

impl ClientError {
    pub(crate) fn io(
        op: &'static str,
        path: &std::path::Path,
        err: impl std::fmt::Display,
    ) -> Self {
        Self::Io {
            op,
            path: path.to_path_buf(),
            reason: err.to_string(),
        }
    }
}
