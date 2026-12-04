//! How the `fuli` command, the window and the daemon talk, and where FULI's files live.
//! Kept free of the database so the `fuli` command stays small and starts fast.

pub mod paths;
pub mod protocol;
pub mod spool;
pub mod transport;

pub use interprocess::local_socket::traits::ListenerExt;
pub use protocol::{
    Caller, FULI_INTERNAL_ENV, IpcRequest, IpcResponse, MemorySnapshot, PARENT_CALL_ENV,
    RESIDENT_BUDGET_MIB, TRACE_ID_ENV, TraceCtx, UiLifecycleState,
};
pub use transport::{
    DEFAULT_IPC_NAME, IPC_NAME_ENV, bind_listener, cleanup_endpoint, read_frame, resolve_ipc_name,
    send_request, socket_name, unix_socket_path, write_frame,
};
