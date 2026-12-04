//! The pipe: accepts one request per connection and answers it. One service per pipe
//! name; a second one finds the name taken and leaves.

use std::io;
use std::path::Path;
use std::sync::Arc;

use fuli_ipc::{
    IpcRequest, IpcResponse, ListenerExt as _, bind_listener, cleanup_endpoint, read_frame,
    send_request, write_frame,
};

use crate::app::App;
use crate::scheduler;

/// Runs the service until it is told to stop.
pub fn run(data_dir: &Path, endpoint: &str) -> io::Result<()> {
    // Bind before opening the database: when another service already owns the pipe,
    // this one must leave without touching the files.
    let listener = bind_listener(endpoint)?;
    let app = Arc::new(App::open(data_dir).map_err(io::Error::other)?);
    app.set_ipc_name(endpoint);
    let background = match app.db_path() {
        Some(db_path) => Some(scheduler::spawn(app.clone(), db_path)?),
        None => None,
    };

    for incoming in listener.incoming() {
        if app.is_shutting_down() {
            break;
        }
        let Ok(stream) = incoming else { continue };
        let app = app.clone();
        let endpoint = endpoint.to_string();
        // A thread per request: requests are short, and one slow caller must not hold
        // up a prompt in another client.
        let spawned = std::thread::Builder::new()
            .name("fuli-request".into())
            .spawn(move || answer(&app, stream, &endpoint));
        if spawned.is_err() {
            continue;
        }
    }

    app.stop_window();
    cleanup_endpoint(endpoint);
    // The background thread notices the shutdown at its next look; it holds nothing
    // that must be flushed, so the process does not wait for it.
    drop(background);
    Ok(())
}

fn answer<S: io::Read + io::Write>(app: &App, mut stream: S, endpoint: &str) {
    let request = match read_frame::<IpcRequest, _>(&mut stream) {
        Ok(request) => request,
        Err(err) => {
            let _ = write_frame(
                &mut stream,
                &IpcResponse::Error {
                    code: "bad_request".into(),
                    message: err.to_string(),
                },
            );
            return;
        }
    };
    let stopping = matches!(request, IpcRequest::Shutdown);
    let response = app.handle(request);
    let _ = write_frame(&mut stream, &response);
    if stopping {
        // The accept loop is waiting for a connection; give it one so it sees the flag.
        let _ = send_request(endpoint, &IpcRequest::Ping);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_ipc::IpcResponse;
    use std::time::{Duration, Instant};

    #[test]
    fn the_service_answers_on_its_pipe_and_stops_when_told() {
        let tag = format!("{}-{}", std::process::id(), fuli_domain::new_id());
        let endpoint = format!("fuli-daemon-test-{tag}");
        let data_dir = std::env::temp_dir().join(format!("fuli-daemon-test-server-{tag}"));
        let served = {
            let (data_dir, endpoint) = (data_dir.clone(), endpoint.clone());
            std::thread::spawn(move || run(&data_dir, &endpoint))
        };

        let deadline = Instant::now() + Duration::from_secs(10);
        let pong = loop {
            match send_request(&endpoint, &IpcRequest::Ping) {
                Ok(response) => break response,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(err) => panic!("the service never answered: {err}"),
            }
        };
        match pong {
            IpcResponse::Pong { pid, db_path, .. } => {
                assert_eq!(pid, std::process::id());
                assert!(db_path.ends_with("fuli-next.db"));
            }
            other => panic!("unexpected {other:?}"),
        }
        // A second service on the same pipe leaves at once.
        assert!(run(&data_dir, &endpoint).is_err());

        assert_eq!(
            send_request(&endpoint, &IpcRequest::Shutdown).unwrap(),
            IpcResponse::Ack
        );
        served.join().unwrap().unwrap();
        assert!(send_request(&endpoint, &IpcRequest::Ping).is_err());
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
