//! The local pipe between the `fuli` command, the window and the daemon: naming, binding,
//! and newline-delimited JSON frames.

use std::io::{self, BufRead, BufReader, Write};

use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Listener, ListenerOptions, Name, NameType, Stream,
    ToFsName, ToNsName, traits::Stream as _,
};
use serde::{Deserialize, Serialize};

use crate::protocol::{IpcRequest, IpcResponse};

/// A different name from the released app's pipe, so the two never answer each other.
pub const DEFAULT_IPC_NAME: &str = "fuli-daemon-next";
pub const IPC_NAME_ENV: &str = "FULI_IPC_NAME";
const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

pub fn resolve_ipc_name(explicit: Option<&str>) -> String {
    if let Some(name) = explicit.filter(|value| !value.trim().is_empty()) {
        return name.trim().to_string();
    }
    if let Ok(env_name) = std::env::var(IPC_NAME_ENV)
        && !env_name.trim().is_empty()
    {
        return env_name.trim().to_string();
    }
    DEFAULT_IPC_NAME.to_string()
}

pub fn socket_name(endpoint: &str) -> io::Result<Name<'static>> {
    if GenericNamespaced::is_supported() {
        let ns = format!("{endpoint}.sock");
        ns.to_ns_name::<GenericNamespaced>().map(Name::into_owned)
    } else {
        let path = unix_socket_path(endpoint);
        path.to_fs_name::<GenericFilePath>().map(Name::into_owned)
    }
}

#[cfg_attr(windows, allow(dead_code))]
pub fn unix_socket_path(endpoint: &str) -> std::path::PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let safe = endpoint
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>();
    base.join(format!("{safe}.sock"))
}

pub fn bind_listener(endpoint: &str) -> io::Result<Listener> {
    if !GenericNamespaced::is_supported() {
        let path = unix_socket_path(endpoint);
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
    }
    let name = socket_name(endpoint)?;
    match ListenerOptions::new().name(name.clone()).create_sync() {
        // On macOS the namespaced socket is a file in /tmp that outlives a crashed or killed
        // daemon. Take it over only if nothing answers on it, so a live daemon is never
        // pushed aside.
        Err(err) if err.kind() == io::ErrorKind::AddrInUse && !endpoint_answers(endpoint) => {
            ListenerOptions::new()
                .name(name)
                .try_overwrite(true)
                .create_sync()
        }
        other => other,
    }
}

/// True when something is accepting connections on `endpoint`.
fn endpoint_answers(endpoint: &str) -> bool {
    socket_name(endpoint).and_then(Stream::connect).is_ok()
}

pub fn cleanup_endpoint(endpoint: &str) {
    if !GenericNamespaced::is_supported() {
        let path = unix_socket_path(endpoint);
        let _ = std::fs::remove_file(path);
    }
}

pub fn send_request(endpoint: &str, request: &IpcRequest) -> io::Result<IpcResponse> {
    let name = socket_name(endpoint)?;
    let mut stream = Stream::connect(name)?;
    write_frame(&mut stream, request)?;
    read_frame(&mut stream)
}

pub fn write_frame<T: Serialize, W: Write>(writer: &mut W, payload: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(payload)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()
}

pub fn read_frame<T: for<'de> Deserialize<'de>, R: io::Read>(reader: &mut R) -> io::Result<T> {
    let mut buf_reader = BufReader::new(reader);
    let mut raw = Vec::with_capacity(256);
    let mut total = 0usize;
    loop {
        let available = buf_reader.fill_buf()?;
        if available.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "IPC peer closed before completing frame",
            ));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            total += pos;
            if total > MAX_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPC frame exceeded limit",
                ));
            }
            raw.extend_from_slice(&available[..pos]);
            buf_reader.consume(pos + 1);
            break;
        }
        total += available.len();
        if total > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC frame exceeded limit",
            ));
        }
        raw.extend_from_slice(available);
        let len = available.len();
        buf_reader.consume(len);
    }
    serde_json::from_slice(&raw).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MemorySnapshot, TraceCtx, UiLifecycleState};
    use interprocess::local_socket::traits::ListenerExt;
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_endpoint(tag: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        format!("fuli-ipc-test-{tag}-{}-{nanos}", std::process::id())
    }

    #[cfg(unix)]
    #[test]
    fn stale_socket_left_by_a_dead_daemon_is_reclaimed_but_a_live_one_is_not() {
        let ep = format!("fuli-stale-{}", std::process::id());
        // A listener that is dropped without cleanup leaves its socket file behind.
        let first = bind_listener(&ep).expect("first bind");
        assert!(
            bind_listener(&ep).is_err(),
            "a live listener must not be taken over"
        );
        std::mem::forget(first);
        let _ = std::fs::remove_file(format!("/tmp/{ep}.sock"));
        let ghost = std::os::unix::net::UnixListener::bind(format!("/tmp/{ep}.sock"));
        drop(ghost);
        let again = bind_listener(&ep);
        cleanup_endpoint(&ep);
        let _ = std::fs::remove_file(format!("/tmp/{ep}.sock"));
        assert!(
            again.is_ok(),
            "stale socket should be reclaimed: {:?}",
            again.err()
        );
    }

    #[test]
    fn a_ping_and_a_hook_event_round_trip_over_the_local_pipe() {
        let endpoint = unique_endpoint("rt");
        let listener = bind_listener(&endpoint).expect("bind test listener");

        let server_ep = endpoint.clone();
        let handle = thread::spawn(move || {
            for incoming in listener.incoming().take(2) {
                let mut stream = incoming.expect("accept stream");
                let req: IpcRequest = read_frame(&mut stream).expect("read request");
                let resp = match req {
                    IpcRequest::Ping => IpcResponse::Pong {
                        version: "1.0.0-next.0".into(),
                        pid: 42,
                        memory: MemorySnapshot {
                            working_set_bytes: 16 * 1024 * 1024,
                            private_bytes: 12 * 1024 * 1024,
                        },
                        ui_pid: None,
                        ui_state: UiLifecycleState::Stopped,
                        uptime_secs: 5,
                        db_path: "memory".into(),
                    },
                    IpcRequest::Hook { event_id, .. } => IpcResponse::HookReply {
                        elapsed_us: 120,
                        inject: Some(format!("seen {event_id}")),
                        note: String::new(),
                    },
                    _ => IpcResponse::Ack,
                };
                write_frame(&mut stream, &resp).expect("write response");
            }
            cleanup_endpoint(&server_ep);
        });

        match send_request(&endpoint, &IpcRequest::Ping).expect("send ping") {
            IpcResponse::Pong { pid, ui_state, .. } => {
                assert_eq!(pid, 42);
                assert_eq!(ui_state, UiLifecycleState::Stopped);
            }
            other => panic!("unexpected ping response: {other:?}"),
        }

        let hook = send_request(
            &endpoint,
            &IpcRequest::Hook {
                event_id: "ev-7".into(),
                event: serde_json::json!({"client_id": "claude-code"}),
                trace: TraceCtx::default(),
                received_at: "2026-12-05T00:00:00Z".into(),
            },
        )
        .expect("send hook");
        assert_eq!(
            hook,
            IpcResponse::HookReply {
                elapsed_us: 120,
                inject: Some("seen ev-7".into()),
                note: String::new(),
            }
        );

        handle.join().expect("server thread finished cleanly");
    }

    #[test]
    fn nothing_listening_is_an_error_not_a_hang() {
        let endpoint = unique_endpoint("none");
        assert!(send_request(&endpoint, &IpcRequest::Ping).is_err());
    }
}
