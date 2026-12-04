//! Kind -> connector. The only place that knows every concrete connector.

use std::sync::Arc;

use fuli_domain::SourceKind;

use crate::connector::KnowledgeConnector;
use crate::git::GitRepoConnector;
use crate::http::UreqTransport;
use crate::markdown::MarkdownFolderConnector;
use crate::mcp::{FEISHU, NOTION, RemoteMcpConnector, SecretSink};

pub fn connector_for(kind: SourceKind, sink: Option<SecretSink>) -> Box<dyn KnowledgeConnector> {
    match kind {
        SourceKind::LocalMarkdown => Box::new(MarkdownFolderConnector),
        SourceKind::GitRepo => Box::new(GitRepoConnector),
        SourceKind::Feishu => Box::new(RemoteMcpConnector::new(
            &FEISHU,
            Arc::new(UreqTransport),
            sink,
        )),
        SourceKind::Notion => Box::new(RemoteMcpConnector::new(
            &NOTION,
            Arc::new(UreqTransport),
            sink,
        )),
    }
}

/// MCP endpoint used for login, for the remote kinds.
pub fn remote_endpoint(kind: SourceKind) -> Option<&'static str> {
    match kind {
        SourceKind::Feishu => Some(FEISHU.endpoint),
        SourceKind::Notion => Some(NOTION.endpoint),
        _ => None,
    }
}
