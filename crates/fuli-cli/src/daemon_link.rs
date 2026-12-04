//! The one way a tool call reaches the background service. A trait so the MCP server and
//! `fuli call` can be tested against a fake without a running service.

use std::io;

use fuli_ipc::{IpcRequest, IpcResponse, send_request};

use crate::context::Context;
use crate::daemon_ctl::{self, START_WAIT};

pub trait Daemon {
    /// Sends one request and returns the answer. `ErrorKind::NotConnected` means the service
    /// is not running and could not be started.
    fn send(&self, req: &IpcRequest) -> io::Result<IpcResponse>;
}

/// The real service over the local pipe. Starts it once when it is not running.
pub struct PipeDaemon<'a> {
    ctx: &'a Context,
}

impl<'a> PipeDaemon<'a> {
    pub fn new(ctx: &'a Context) -> Self {
        Self { ctx }
    }
}

impl Daemon for PipeDaemon<'_> {
    fn send(&self, req: &IpcRequest) -> io::Result<IpcResponse> {
        let first = match send_request(&self.ctx.ipc_name, req) {
            Ok(reply) => return Ok(reply),
            Err(err) => err,
        };
        // The service is up but this request failed: sending it again could repeat a write.
        if daemon_ctl::is_running(self.ctx) {
            return Err(first);
        }
        match daemon_ctl::ensure_running(self.ctx, START_WAIT) {
            Ok(_) => send_request(&self.ctx.ipc_name, req),
            Err(err) => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                format!("{err:?}"),
            )),
        }
    }
}

#[cfg(test)]
pub mod testing {
    //! A stand-in service that answers with a fixed reply and remembers what it was sent.

    use std::cell::RefCell;
    use std::io;

    use fuli_ipc::{IpcRequest, IpcResponse};

    use super::Daemon;

    type Reply = Box<dyn Fn() -> io::Result<IpcResponse>>;

    pub struct FakeDaemon {
        reply: Reply,
        pub seen: RefCell<Vec<IpcRequest>>,
    }

    impl FakeDaemon {
        pub fn answering(reply: impl Fn() -> io::Result<IpcResponse> + 'static) -> Self {
            Self {
                reply: Box::new(reply),
                seen: RefCell::new(Vec::new()),
            }
        }

        /// A service that must never be asked.
        pub fn untouchable() -> Self {
            Self::answering(|| panic!("the service must not be asked"))
        }
    }

    impl Daemon for FakeDaemon {
        fn send(&self, req: &IpcRequest) -> io::Result<IpcResponse> {
            self.seen.borrow_mut().push(req.clone());
            (self.reply)()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::{TempDir, context};

    #[test]
    fn a_service_that_cannot_start_reads_as_not_connected() {
        let dir = TempDir::new("link");
        let ctx = context("link", dir.path());
        let err = PipeDaemon::new(&ctx)
            .send(&IpcRequest::Ping)
            .expect_err("nothing is listening");
        assert_eq!(err.kind(), io::ErrorKind::NotConnected);
    }
}
