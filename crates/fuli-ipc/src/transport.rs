//! The local pipe between the `fuli` command, the window and the daemon: naming, binding,
//! and newline-delimited JSON frames.

use std::io::{self, BufRead, BufReader, Write};
use std::sync::mpsc;
use std::time::Duration;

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

/// The pipe's options. On Windows it also admits sandboxed hooks of the same logon session
/// (see [`crate::pipe_access`]); if that cannot be worked out, the default access stands.
fn listener_options(name: Name<'static>) -> ListenerOptions<'static> {
    let options = ListenerOptions::new().name(name);
    #[cfg(windows)]
    {
        use interprocess::os::windows::local_socket::ListenerOptionsExt;
        match crate::pipe_access::same_login_descriptor() {
            Ok(sd) => return options.security_descriptor(sd),
            Err(e) => eprintln!("fuli: the pipe keeps its default access: {e}"),
        }
    }
    options
}

pub fn bind_listener(endpoint: &str) -> io::Result<Listener> {
    if !GenericNamespaced::is_supported() {
        let path = unix_socket_path(endpoint);
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
    }
    let name = socket_name(endpoint)?;
    match listener_options(name.clone()).create_sync() {
        // On macOS the namespaced socket is a file in /tmp that outlives a crashed or killed
        // daemon. Take it over only if nothing answers on it, so a live daemon is never
        // pushed aside.
        Err(err) if err.kind() == io::ErrorKind::AddrInUse && !endpoint_answers(endpoint) => {
            listener_options(name).try_overwrite(true).create_sync()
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

/// Like [`send_request`], but gives up after `wait`. For callers that must never hold up
/// the program that started them (a client's hook): a service that is busy or stuck then
/// costs that program `wait` at most. The pipe itself has no timeout on every platform, so
/// the exchange runs on a helper thread that is left behind when time is up; it ends with
/// the calling process.
pub fn send_request_within(
    endpoint: &str,
    request: &IpcRequest,
    wait: Duration,
) -> io::Result<IpcResponse> {
    let (answer, waiting) = mpsc::channel();
    let endpoint = endpoint.to_string();
    let request = request.clone();
    std::thread::Builder::new()
        .name("fuli-ipc-request".into())
        .spawn(move || {
            let _ = answer.send(send_request(&endpoint, &request));
        })?;
    match waiting.recv_timeout(wait) {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the FULI service did not answer in time",
        )),
    }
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

    #[test]
    fn a_live_listener_is_never_taken_over_and_its_name_is_free_once_it_is_gone() {
        let ep = unique_endpoint("live");
        let first = bind_listener(&ep).expect("first bind");
        assert!(
            bind_listener(&ep).is_err(),
            "a live listener must not be taken over"
        );
        drop(first);
        let again = bind_listener(&ep);
        cleanup_endpoint(&ep);
        assert!(again.is_ok(), "the name should be free: {:?}", again.err());
    }

    /// Only where the name is a file: on Linux it lives in the kernel and leaves with the
    /// process that held it, so nothing stale can be left behind.
    #[cfg(target_os = "macos")]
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
    fn a_service_that_never_answers_costs_only_the_wait() {
        let endpoint = unique_endpoint("slow");
        let listener = bind_listener(&endpoint).expect("bind test listener");
        let (release, held) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            // Accepts and reads, then says nothing until the test lets go.
            let mut stream = listener.incoming().next().unwrap().expect("accept stream");
            let _: IpcRequest = read_frame(&mut stream).expect("read request");
            let _ = held.recv();
        });
        let started = std::time::Instant::now();
        let err = send_request_within(&endpoint, &IpcRequest::Ping, Duration::from_millis(150))
            .expect_err("no answer comes");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        release.send(()).unwrap();
        server.join().unwrap();
        cleanup_endpoint(&endpoint);

        let nobody = unique_endpoint("slow-none");
        let err = send_request_within(&nobody, &IpcRequest::Ping, Duration::from_secs(2))
            .expect_err("nothing is listening");
        assert_ne!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn nothing_listening_is_an_error_not_a_hang() {
        let endpoint = unique_endpoint("none");
        assert!(send_request(&endpoint, &IpcRequest::Ping).is_err());
    }
}
