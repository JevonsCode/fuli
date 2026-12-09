//! FULI's resident background service: the one process that owns the database. It takes
//! hook events and tool calls over the pipe, and tidies memory when the person is idle.
//! Kept small on purpose: no window toolkit, nothing loaded that an idle service does not need.

pub mod app;
pub mod calls;
pub mod context;
pub mod daemon_log;
pub mod entry;
pub mod git_remote;
pub mod hooks;
pub mod live_sources;
pub mod memory_probe;
pub mod model_source;
pub mod past_sessions;
pub mod scheduler;
pub mod server;
pub mod settings;
pub mod source_sync;
pub mod spool_pickup;
pub mod tools;
pub mod tray;
pub mod ui_process;
pub mod waking;
