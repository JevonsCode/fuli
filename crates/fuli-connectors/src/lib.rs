//! Read-only third-party knowledge sources for FULI (upper module).
//!
//! A source belongs to one project, or to none (every project may search it), and FULI
//! never writes back to it. Local folders and Git repos are copied into the store's
//! `source_docs`, where recall finds them; Feishu and Notion are asked live through their
//! remote MCP servers, all at once and never past a deadline.

pub mod connector;
pub mod federation;
pub mod git;
pub mod http;
pub mod markdown;
pub mod mcp;
pub mod oauth;
pub mod registry;
pub mod scope;
pub mod secrets;
pub mod setup;
pub mod sync;
mod text;

pub use connector::{
    Capabilities, ChangePage, ConnectorCtx, ConnectorError, ConnectorResult, DegradedReason,
    ExternalDoc, ExternalHit, FederatedQuery, KnowledgeConnector, SourceIdentity,
};
pub use federation::{ConnectorFederation, DEFAULT_DEADLINE, ExternalCandidate, FederatedBatch};
pub use registry::{connector_for, remote_endpoint};
pub use scope::{SourceScope, glob_match};
pub use secrets::{KEYRING_SERVICE, KeyringSecrets, MemorySecrets, SecretStore};
pub use setup::{
    ConnectionTest, NewSource, SetupError, SourceView, add_source, list_sources, reauthorize,
    remove_source, test_connection,
};
pub use sync::{SyncError, SyncReport, sync_cached_source};
