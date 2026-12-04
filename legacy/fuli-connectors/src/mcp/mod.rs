//! One MCP client adapter shared by every remote source (Feishu, Notion).

pub mod client;
pub mod extract;
pub mod remote;

pub use remote::{FEISHU, NOTION, RemoteMcpConnector, RemoteProfile, SecretSink};
