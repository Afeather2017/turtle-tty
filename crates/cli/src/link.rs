//! The IPC connection behind the CLI, as an injectable trait.

use putty_ipc::{IpcClient, IpcError, Request, Response};

/// The one IPC operation the CLI needs. Tests implement this against a
/// fake and hand it to [`run_with`](crate::run_with).
pub trait IpcLink {
    fn request(&mut self, req: &Request) -> Result<Response, IpcError>;
}

/// The real link: one lazily-created connection, reused for every request
/// of the invocation (so `run` can open/send/wait/capture/close over a
/// single connection).
pub struct LiveLink {
    client: Option<IpcClient>,
}

impl LiveLink {
    /// No connection yet; the first request connects.
    pub fn new() -> LiveLink {
        LiveLink { client: None }
    }
}

impl Default for LiveLink {
    fn default() -> LiveLink {
        LiveLink::new()
    }
}

impl IpcLink for LiveLink {
    fn request(&mut self, req: &Request) -> Result<Response, IpcError> {
        if self.client.is_none() {
            self.client = Some(IpcClient::connect()?);
        }
        match &self.client {
            Some(client) => client.request(req),
            None => Err(IpcError::internal("the IPC connection is missing")),
        }
    }
}
