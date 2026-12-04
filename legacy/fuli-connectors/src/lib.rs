//! Read-only third-party knowledge sources for FULI (upper module).
//!
//! Each source is a read-only `KnowledgeBase` attached to a project with its own scope.
//! Local folders and Git repos are cached into the kernel's `kb_source_docs` index;
//! Feishu and Notion are asked on demand through their remote MCP servers. Search
//! merging lives in the kernel (`fuli-search`); this crate only implements its
//! `FederationPort`.

pub mod connector;
pub mod federation;
pub mod git;
pub mod http;
pub mod markdown;
pub mod mcp;
pub mod oauth;
pub mod registry;
pub mod secrets;
pub mod setup;
pub mod sync;
mod text;

pub use connector::{
    Capabilities, ChangePage, ConnectorCtx, ConnectorError, ConnectorResult, ExternalDoc,
    ExternalHit, FederatedQuery, KnowledgeConnector, SourceIdentity,
};
pub use federation::{ConnectorFederation, DEFAULT_DEADLINE};
pub use registry::{connector_for, remote_endpoint};
pub use secrets::{KEYRING_SERVICE, KeyringSecrets, MemorySecrets, SecretStore};
pub use setup::{
    ConnectionTest, NewSource, SetupError, SourceView, add_source, list_sources, reauthorize,
    remove_source, test_connection,
};
pub use sync::{SyncReport, sync_cached_source};
