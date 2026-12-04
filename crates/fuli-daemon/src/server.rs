//! The pipe: accepts one request per connection and answers it. One service per pipe
//! name; a second one finds the name taken and leaves.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

use fuli_ipc::{
    IpcRequest, IpcResponse, Listener, ListenerExt as _, bind_listener, cleanup_endpoint,
    read_frame, send_request, write_frame,
};

use crate::app::App;
use crate::{scheduler, waking};

/// A service that is answering on its pipe.
pub struct Running {
    app: Arc<App>,
    accepting: JoinHandle<()>,
}

impl Running {
    pub fn app(&self) -> &Arc<App> {
        &self.app
    }

    /// Returns once the service has been told to stop and has left its pipe.
    pub fn wait(self) -> io::Result<()> {
        self.accepting
            .join()
            .map_err(|_| io::Error::other("the service stopped unexpectedly"))
    }
}

/// Runs the service until it is told to stop.
pub fn run(data_dir: &Path, endpoint: &str) -> io::Result<()> {
    start(data_dir, endpoint)?.wait()
}

/// Starts answering on the pipe and returns at once, leaving the calling thread free
/// (the tray needs the process's main thread).
pub fn start(data_dir: &Path, endpoint: &str) -> io::Result<Running> {
    // Bind before opening the database: when another service already owns the pipe,
    // this one must leave without touching the files.
    let listener = bind_listener(endpoint)?;
    let app = App::open(data_dir).map_err(io::Error::other)?.into_shared();
    app.set_ipc_name(endpoint);
    app.set_waker(Arc::new(waking::ClientWaker));
    if let Some(db_path) = app.db_path() {
        // The background thread notices a shutdown at its next look and holds nothing
        // that must be flushed, so nobody waits for it.
        scheduler::spawn(app.clone(), db_path)?;
    }
    let accepting = {
        let (app, endpoint) = (app.clone(), endpoint.to_string());
        std::thread::Builder::new()
            .name("fuli-accept".into())
            .spawn(move || accept(listener, &app, &endpoint))?
    };
    Ok(Running { app, accepting })
}

fn accept(listener: Listener, app: &Arc<App>, endpoint: &str) {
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
    waking::let_wakes_stop(app);
    cleanup_endpoint(endpoint);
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
