//! How the `fuli` command, the window and the daemon talk, and where FULI's files live.
//! Kept free of the database so the `fuli` command stays small and starts fast.

pub mod protocol;
pub mod spool;
pub mod tools;
pub mod transport;

#[cfg(windows)]
mod pipe_access;
pub use interprocess::local_socket::Listener;
pub use interprocess::local_socket::traits::ListenerExt;
pub use protocol::{
    Caller, IpcRequest, IpcResponse, MemorySnapshot, PARENT_CALL_ENV, RESIDENT_BUDGET_MIB,
    TRACE_ID_ENV, TraceCtx, UiLifecycleState,
};
pub use transport::{
    DEFAULT_IPC_NAME, IPC_NAME_ENV, bind_listener, cleanup_endpoint, read_frame, resolve_ipc_name,
    send_request, send_request_within, socket_name, unix_socket_path, write_frame,
};
