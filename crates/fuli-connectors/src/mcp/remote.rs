//! Federated connector over a vendor's remote MCP server. Feishu and Notion differ only
//! in their [`RemoteProfile`]: endpoint, tool names and argument shapes. Tool names are
//! discovered with `tools/list`; the profile lists the known names first.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fuli_domain::SourceKind;

use crate::scope::SourceScope;
use serde_json::{Value, json};

use crate::connector::{
    Capabilities, ConnectorCtx, ConnectorError, ConnectorResult, ExternalDoc, ExternalHit,
    FederatedQuery, KnowledgeConnector, SourceIdentity, rank_score,
};
use crate::http::HttpTransport;
use crate::mcp::client::McpClient;
use crate::mcp::extract::{extract_doc, extract_hits};
use crate::oauth::{self, StoredToken, unix_now};
use crate::secrets::SecretStore;
use crate::text::content_hash;

pub struct RemoteProfile {
    pub kind: SourceKind,
    pub endpoint: &'static str,
    pub search_tools: &'static [&'static str],
    pub fetch_tools: &'static [&'static str],
    pub search_args: fn(query: &str, top_k: usize, root: Option<&str>) -> Value,
    pub fetch_args: fn(uri: &str) -> Value,
    /// The search tool can restrict to a root (one call per root). Otherwise roots are
    /// applied as a URI filter on the results.
    pub roots_in_query: bool,
}

pub static FEISHU: RemoteProfile = RemoteProfile {
    kind: SourceKind::Feishu,
    endpoint: "https://mcp.feishu.cn/mcp",
    search_tools: &["search-doc", "search_doc", "docs_search"],
    fetch_tools: &["fetch-doc", "fetch_doc", "docs_fetch"],
    search_args: |q, k, _| json!({ "query": q, "page": { "size": k.min(20) } }),
    fetch_args: |uri| json!({ "doc_id": uri }),
    roots_in_query: false,
};

pub static NOTION: RemoteProfile = RemoteProfile {
    kind: SourceKind::Notion,
    endpoint: "https://mcp.notion.com/mcp",
    search_tools: &["notion-search", "search"],
    fetch_tools: &["notion-fetch", "fetch"],
    search_args: |q, k, root| {
        let mut a = json!({ "query": q, "page_size": k.min(25) });
        if let Some(r) = root {
            a["page_url"] = json!(r);
        }
        a
    },
    fetch_args: |uri| json!({ "id": uri }),
    roots_in_query: true,
};

/// Where a refreshed token is written back (the keychain entry of this source).
#[derive(Clone)]
pub struct SecretSink {
    pub store: Arc<dyn SecretStore>,
    pub account: String,
}

pub struct RemoteMcpConnector {
    profile: &'static RemoteProfile,
    http: Arc<dyn HttpTransport>,
    sink: Option<SecretSink>,
}

struct Session {
    client: McpClient,
    search_tool: Option<String>,
    fetch_tool: Option<String>,
}

fn pick_tool(names: &[String], known: &[&str], keyword: &str) -> Option<String> {
    known
        .iter()
        .find_map(|k| names.iter().find(|n| n.as_str() == *k))
        .or_else(|| {
            names.iter().find(|n| {
                let l = n.to_lowercase();
                l.contains(keyword)
                    && !["user", "agent", "session", "connector", "calendar"]
                        .iter()
                        .any(|x| l.contains(x))
            })
        })
        .cloned()
}

impl RemoteMcpConnector {
    pub fn new(
        profile: &'static RemoteProfile,
        http: Arc<dyn HttpTransport>,
        sink: Option<SecretSink>,
    ) -> Self {
        Self {
            profile,
            http,
            sink,
        }
    }

    fn endpoint(&self, ctx: &ConnectorCtx) -> ConnectorResult<String> {
        let ep = ctx.config_str("endpoint").unwrap_or(self.profile.endpoint);
        if !ep.starts_with("https://") {
            return Err(ConnectorError::Other("只支持 https 地址".into()));
        }
        Ok(ep.to_string())
    }

    fn token(&self, ctx: &ConnectorCtx, force_refresh: bool) -> ConnectorResult<StoredToken> {
        let raw = ctx
            .secret
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ConnectorError::Auth("还没有登录".into()))?;
        let tok = StoredToken::from_secret(raw);
        let can_refresh = tok.refresh_token.is_some() && !tok.token_endpoint.is_empty();
        if (force_refresh && can_refresh) || tok.needs_refresh(unix_now()) {
            let fresh = oauth::refresh(self.http.as_ref(), &tok)?;
            // Refresh tokens rotate: persist before the next request uses it.
            if let Some(sink) = &self.sink {
                sink.store.set(&sink.account, &fresh.to_secret())?;
            }
            return Ok(fresh);
        }
        Ok(tok)
    }

    fn open(&self, ctx: &ConnectorCtx, deadline: Instant) -> ConnectorResult<Session> {
        let endpoint = self.endpoint(ctx)?;
        let attempt = |force: bool| -> ConnectorResult<Session> {
            let tok = self.token(ctx, force)?;
            let mut client = McpClient::new(
                self.http.clone(),
                endpoint.clone(),
                Some(tok.access_token),
                deadline,
            );
            client.initialize()?;
            let names = client.list_tools()?;
            Ok(Session {
                search_tool: pick_tool(&names, self.profile.search_tools, "search"),
                fetch_tool: pick_tool(&names, self.profile.fetch_tools, "fetch"),
                client,
            })
        };
        match attempt(false) {
            // An access token can be revoked before its clock expiry: refresh once.
            Err(ConnectorError::Auth(_)) if self.has_refresh(ctx) => attempt(true),
            other => other,
        }
    }

    fn has_refresh(&self, ctx: &ConnectorCtx) -> bool {
        ctx.secret
            .as_deref()
            .map(StoredToken::from_secret)
            .is_some_and(|t| t.refresh_token.is_some() && !t.token_endpoint.is_empty())
    }

    fn roots<'a>(&self, scope: &'a SourceScope) -> Vec<Option<&'a str>> {
        if self.profile.roots_in_query && !scope.roots.is_empty() {
            scope
                .roots
                .iter()
                .take(3)
                .map(|r| Some(r.as_str()))
                .collect()
        } else {
            vec![None]
        }
    }
}

impl KnowledgeConnector for RemoteMcpConnector {
    fn kind(&self) -> SourceKind {
        self.profile.kind
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            search: true,
            fetch: true,
            list_changes: false,
        }
    }

    fn validate(&self, ctx: &ConnectorCtx) -> ConnectorResult<SourceIdentity> {
        let s = self.open(ctx, Instant::now() + Duration::from_secs(15))?;
        if s.search_tool.is_none() {
            return Err(ConnectorError::Unsupported(
                "这个账号没有开放文档搜索".into(),
            ));
        }
        Ok(SourceIdentity {
            display_name: self.profile.kind.cite_label().to_string(),
            detail: if s.fetch_tool.is_some() {
                "已连接 · 可以搜索和读取文档".into()
            } else {
                "已连接 · 可以搜索文档".into()
            },
            doc_count: None,
        })
    }

    fn search(&self, ctx: &ConnectorCtx, q: &FederatedQuery) -> ConnectorResult<Vec<ExternalHit>> {
        let mut s = self.open(ctx, q.deadline)?;
        let tool = s
            .search_tool
            .clone()
            .ok_or_else(|| ConnectorError::Unsupported("没有文档搜索工具".into()))?;
        let mut best: HashMap<String, ExternalHit> = HashMap::new();
        let mut first_err = None;
        for query in q.queries.iter().take(3) {
            for root in self.roots(&ctx.scope) {
                if q.remaining().is_err() {
                    break;
                }
                let result = match s
                    .client
                    .call_tool(&tool, (self.profile.search_args)(query, q.top_k, root))
                {
                    Ok(r) => r,
                    Err(e @ ConnectorError::Auth(_)) => return Err(e),
                    Err(e) => {
                        first_err.get_or_insert(e);
                        continue;
                    }
                };
                for (rank, h) in extract_hits(&result).into_iter().enumerate() {
                    if !self.profile.roots_in_query && !ctx.scope.allows_uri(&h.uri) {
                        continue;
                    }
                    let score = rank_score(rank);
                    let keep = best.get(&h.uri).is_none_or(|prev| prev.score < score);
                    if keep {
                        best.insert(
                            h.uri.clone(),
                            ExternalHit {
                                uri: h.uri,
                                title: h.title,
                                snippet: h.snippet,
                                score,
                                updated_at: h.updated_at,
                                author: h.author,
                            },
                        );
                    }
                }
            }
        }
        if best.is_empty()
            && let Some(e) = first_err
        {
            return Err(e);
        }
        let mut hits: Vec<ExternalHit> = best.into_values().collect();
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(q.top_k.max(1));
        Ok(hits)
    }

    fn fetch(&self, ctx: &ConnectorCtx, uri: &str) -> ConnectorResult<ExternalDoc> {
        let mut s = self.open(ctx, Instant::now() + Duration::from_secs(15))?;
        let tool = s
            .fetch_tool
            .clone()
            .ok_or_else(|| ConnectorError::Unsupported("没有读取文档的工具".into()))?;
        let result = s.client.call_tool(&tool, (self.profile.fetch_args)(uri))?;
        let (title, body) = extract_doc(&result);
        Ok(ExternalDoc {
            uri: uri.to_string(),
            rel_path: String::new(),
            content_hash: content_hash(body.as_bytes()),
            title,
            body,
            links: Vec::new(),
            updated_at: String::new(),
            author: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::ScriptedTransport;
    use crate::secrets::MemorySecrets;

    fn handshake(t: &ScriptedTransport, tools: &[&str]) {
        t.push_json(
            200,
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}),
            &[("Mcp-Session-Id", "sid")],
        );
        t.push_raw(202, "", &[]);
        let tools: Vec<Value> = tools.iter().map(|n| json!({ "name": n })).collect();
        t.push_json(
            200,
            json!({"jsonrpc":"2.0","id":2,"result":{"tools":tools}}),
            &[],
        );
    }

    fn tool_reply(id: u64, payload: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":payload.to_string()}]}})
    }

    fn ctx(secret: Option<&str>, scope: SourceScope) -> ConnectorCtx {
        ConnectorCtx {
            config: json!({}),
            secret: secret.map(str::to_string),
            scope,
        }
    }

    fn query(q: &str) -> FederatedQuery {
        FederatedQuery {
            queries: vec![q.into()],
            top_k: 5,
            deadline: Instant::now() + Duration::from_secs(5),
        }
    }

    #[test]
    fn feishu_search_discovers_tools_filters_roots_and_ranks() {
        let t = Arc::new(ScriptedTransport::default());
        handshake(&t, &["create-doc", "search-doc", "fetch-doc"]);
        t.push_json(
            200,
            tool_reply(3, json!({"code":0,"data":{"items":[
                {"title":"生产发布流程","url":"https://t.feishu.cn/wiki/SPACE1/a","summary":"模板","owner_name":"周"},
                {"title":"别的空间","url":"https://t.feishu.cn/wiki/OTHER/b","summary":"x"},
                {"title":"发布清单","url":"https://t.feishu.cn/wiki/SPACE1/c","summary":"y"}]}})),
            &[],
        );
        let c = RemoteMcpConnector::new(&FEISHU, t.clone(), None);
        let scope = SourceScope {
            path_globs: vec![],
            roots: vec!["SPACE1".into()],
        };
        let hits = c
            .search(&ctx(Some("user-token"), scope), &query("发布流程"))
            .unwrap();
        let titles: Vec<&str> = hits.iter().map(|h| h.title.as_str()).collect();
        assert_eq!(titles, vec!["生产发布流程", "发布清单"]);
        assert!(hits[0].score > hits[1].score && hits[0].score <= 1.0);
        let seen = t.seen.lock().unwrap();
        assert_eq!(seen[0].url, "https://mcp.feishu.cn/mcp");
        assert_eq!(seen[0].header("Authorization"), Some("Bearer user-token"));
        let call = seen[3].body.clone().unwrap();
        assert!(call.contains("\"name\":\"search-doc\"") && call.contains("\"size\":5"));
        assert_eq!(seen[3].header("Mcp-Name"), Some("search-doc"));
    }

    #[test]
    fn notion_scopes_by_page_url_and_fetches_pages() {
        let t = Arc::new(ScriptedTransport::default());
        handshake(&t, &["notion-search", "notion-fetch"]);
        t.push_json(
            200,
            tool_reply(3, json!({"results":[{"title":"Roadmap","url":"https://www.notion.so/r-1","highlight":"Q3"}]})),
            &[],
        );
        let c = RemoteMcpConnector::new(&NOTION, t.clone(), None);
        let scope = SourceScope {
            path_globs: vec![],
            roots: vec!["https://www.notion.so/Team-abc".into()],
        };
        let hits = c
            .search(&ctx(Some("tok"), scope.clone()), &query("roadmap"))
            .unwrap();
        assert_eq!(hits[0].uri, "https://www.notion.so/r-1");
        assert!(
            t.seen.lock().unwrap()[3]
                .body
                .as_deref()
                .unwrap()
                .contains("\"page_url\":\"https://www.notion.so/Team-abc\"")
        );

        handshake(&t, &["notion-search", "notion-fetch"]);
        t.push_json(
            200,
            tool_reply(
                3,
                json!({"title":"Roadmap","markdown":"# Roadmap\nQ3 计划"}),
            ),
            &[],
        );
        let doc = c
            .fetch(&ctx(Some("tok"), scope), "https://www.notion.so/r-1")
            .unwrap();
        assert_eq!(doc.title, "Roadmap");
        assert!(doc.body.contains("Q3 计划"));
    }

    #[test]
    fn missing_or_rejected_token_is_auth_and_refresh_is_persisted() {
        let t = Arc::new(ScriptedTransport::default());
        let c = RemoteMcpConnector::new(&NOTION, t.clone(), None);
        assert!(matches!(
            c.search(&ctx(None, SourceScope::default()), &query("x")),
            Err(ConnectorError::Auth(_))
        ));
        t.push_raw(401, "", &[("WWW-Authenticate", "Bearer")]);
        assert!(matches!(
            c.search(&ctx(Some("bad"), SourceScope::default()), &query("x")),
            Err(ConnectorError::Auth(_))
        ));

        // Expired token with refresh: refresh first, store the rotated token, then search.
        let secrets = Arc::new(MemorySecrets::default());
        let sink = SecretSink {
            store: secrets.clone(),
            account: "source:n1".into(),
        };
        let c = RemoteMcpConnector::new(&NOTION, t.clone(), Some(sink));
        let expired = StoredToken {
            access_token: "old".into(),
            refresh_token: Some("rt1".into()),
            expires_at: Some(1),
            client_id: "c".into(),
            token_endpoint: "https://mcp.notion.com/token".into(),
            resource: "https://mcp.notion.com/mcp".into(),
        };
        t.push_json(
            200,
            json!({"access_token":"new","refresh_token":"rt2","expires_in":28800}),
            &[],
        );
        handshake(&t, &["notion-search"]);
        t.push_json(200, tool_reply(3, json!({"results":[]})), &[]);
        let hits = c
            .search(
                &ctx(Some(&expired.to_secret()), SourceScope::default()),
                &query("x"),
            )
            .unwrap();
        assert!(hits.is_empty());
        let stored = StoredToken::from_secret(&secrets.get("source:n1").unwrap().unwrap());
        assert_eq!(stored.access_token, "new");
        assert_eq!(stored.refresh_token.as_deref(), Some("rt2"));
        let seen = t.seen.lock().unwrap();
        assert_eq!(
            seen.last().unwrap().header("Authorization"),
            Some("Bearer new")
        );
    }

    #[test]
    fn plain_http_endpoints_are_refused() {
        let t = Arc::new(ScriptedTransport::default());
        let c = RemoteMcpConnector::new(&FEISHU, t, None);
        let mut cx = ctx(Some("tok"), SourceScope::default());
        cx.config = json!({ "endpoint": "http://evil.example/mcp" });
        assert!(c.validate(&cx).is_err());
    }
}
