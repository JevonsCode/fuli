//! Kind -> connector. The only place that knows every concrete connector.

use std::sync::Arc;

use fuli_domain::KbSourceKind;

use crate::connector::KnowledgeConnector;
use crate::git::GitRepoConnector;
use crate::http::UreqTransport;
use crate::markdown::MarkdownFolderConnector;
use crate::mcp::{FEISHU, NOTION, RemoteMcpConnector, SecretSink};

pub fn connector_for(kind: KbSourceKind, sink: Option<SecretSink>) -> Box<dyn KnowledgeConnector> {
    match kind {
        KbSourceKind::LocalMarkdown => Box::new(MarkdownFolderConnector),
        KbSourceKind::GitRepo => Box::new(GitRepoConnector),
        KbSourceKind::Feishu => Box::new(RemoteMcpConnector::new(
            &FEISHU,
            Arc::new(UreqTransport),
            sink,
        )),
        KbSourceKind::Notion => Box::new(RemoteMcpConnector::new(
            &NOTION,
            Arc::new(UreqTransport),
            sink,
        )),
    }
}

/// MCP endpoint used for login, for the remote kinds.
pub fn remote_endpoint(kind: KbSourceKind) -> Option<&'static str> {
    match kind {
        KbSourceKind::Feishu => Some(FEISHU.endpoint),
        KbSourceKind::Notion => Some(NOTION.endpoint),
        _ => None,
    }
}
