//! MCP authorization (OAuth 2.1 + PKCE, per the MCP 2025-11-25 auth spec) for remote
//! sources. Feishu and Notion both publish protected-resource metadata (RFC 9728),
//! authorization-server metadata (RFC 8414) and dynamic client registration (RFC 7591),
//! so one flow serves both:
//!
//! 1. [`discover`] resource + authorization server metadata (require `S256`).
//! 2. [`register_client`] as a public client with a loopback redirect.
//! 3. Open [`authorization_url`] in the browser; [`LoopbackRedirect::wait_for_code`]
//!    receives the code on `127.0.0.1`.
//! 4. [`exchange_code`]; later [`refresh`] (refresh tokens rotate; `invalid_grant` means
//!    reauthorize).
//!
//! The resulting [`StoredToken`] is serialized into the OS keychain, never SQLite.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::connector::{ConnectorError, ConnectorResult};
use crate::http::{HttpRequest, HttpTransport, form_encode, parse_query};

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// Refresh this long before the access token expires.
const REFRESH_EARLY_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthServer {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    /// The MCP endpoint the token is for (`resource` parameter, RFC 8707).
    pub resource: String,
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// What goes into the keychain. A bare bearer token (pasted by the user) is stored as
/// `StoredToken { access_token, ..Default }`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredToken {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resource: String,
}

impl std::fmt::Debug for StoredToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredToken")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl StoredToken {
    /// Parse a keychain value: our JSON, or a raw bearer token.
    pub fn from_secret(raw: &str) -> Self {
        serde_json::from_str(raw).unwrap_or_else(|_| Self {
            access_token: raw.trim().to_string(),
            ..Default::default()
        })
    }

    pub fn to_secret(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn needs_refresh(&self, now: u64) -> bool {
        self.refresh_token.is_some()
            && !self.token_endpoint.is_empty()
            && self
                .expires_at
                .is_some_and(|exp| now + REFRESH_EARLY_SECS >= exp)
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// PKCE verifier (32 random bytes, base64url) and its S256 challenge.
pub fn pkce_pair() -> (String, String) {
    let mut bytes = Vec::with_capacity(32);
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    let verifier = URL_SAFE_NO_PAD.encode(&bytes);
    (verifier.clone(), pkce_challenge(&verifier))
}

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn random_state() -> String {
    URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes())
}

/// `resource_metadata="…"` from a `WWW-Authenticate` header (RFC 9728 §5.1).
pub fn resource_metadata_hint(www_authenticate: &str) -> Option<String> {
    let idx = www_authenticate.find("resource_metadata=")?;
    let rest = &www_authenticate[idx + "resource_metadata=".len()..];
    let rest = rest.trim_start_matches('"');
    let end = rest.find(['"', ',', ' ']).unwrap_or(rest.len());
    Some(rest[..end].to_string()).filter(|s| !s.is_empty())
}

fn origin_and_path(url: &str) -> (String, String) {
    let scheme_end = url.find("://").map(|i| i + 3).unwrap_or(0);
    match url[scheme_end..].find('/') {
        Some(i) => (
            url[..scheme_end + i].to_string(),
            url[scheme_end + i..].trim_end_matches('/').to_string(),
        ),
        None => (url.to_string(), String::new()),
    }
}

fn get_json(http: &dyn HttpTransport, url: &str) -> ConnectorResult<Option<Value>> {
    let resp = http.send(&HttpRequest {
        method: "GET",
        url: url.to_string(),
        headers: vec![("Accept".into(), "application/json".into())],
        body: None,
        timeout: HTTP_TIMEOUT,
    })?;
    if resp.status != 200 {
        return Ok(None);
    }
    Ok(serde_json::from_str(&resp.body).ok())
}

/// Find the authorization server for an MCP endpoint.
pub fn discover(
    http: &dyn HttpTransport,
    mcp_endpoint: &str,
    www_authenticate_hint: Option<&str>,
) -> ConnectorResult<AuthServer> {
    let (origin, path) = origin_and_path(mcp_endpoint);
    let mut candidates = Vec::new();
    if let Some(h) = www_authenticate_hint.and_then(resource_metadata_hint) {
        candidates.push(h);
    }
    if !path.is_empty() {
        candidates.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ));
    }
    candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));

    let mut resource = mcp_endpoint.to_string();
    let mut auth_base = origin.clone();
    let mut scopes = Vec::new();
    for url in candidates {
        if let Some(meta) = get_json(http, &url)? {
            if let Some(r) = meta.get("resource").and_then(Value::as_str) {
                resource = r.to_string();
            }
            if let Some(a) = meta
                .get("authorization_servers")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
            {
                auth_base = a.trim_end_matches('/').to_string();
            }
            scopes = meta
                .get("scopes_supported")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            break;
        }
    }

    let (as_origin, as_path) = origin_and_path(&auth_base);
    let as_candidates = [
        format!("{as_origin}/.well-known/oauth-authorization-server{as_path}"),
        format!("{as_origin}/.well-known/openid-configuration{as_path}"),
        format!("{auth_base}/.well-known/openid-configuration"),
    ];
    for url in as_candidates {
        let Some(meta) = get_json(http, &url)? else {
            continue;
        };
        let s = |k: &str| meta.get(k).and_then(Value::as_str).map(str::to_string);
        let (Some(authorization_endpoint), Some(token_endpoint)) =
            (s("authorization_endpoint"), s("token_endpoint"))
        else {
            continue;
        };
        let s256 = meta
            .get("code_challenge_methods_supported")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|m| m.as_str() == Some("S256")));
        if !s256 {
            return Err(ConnectorError::Unsupported(
                "授权服务不支持 PKCE S256，无法安全登录".into(),
            ));
        }
        return Ok(AuthServer {
            issuer: s("issuer").unwrap_or_else(|| auth_base.clone()),
            authorization_endpoint,
            token_endpoint,
            registration_endpoint: s("registration_endpoint"),
            resource,
            scopes,
        });
    }
    Err(ConnectorError::Unsupported(
        "找不到这个服务的登录方式".into(),
    ))
}

/// Dynamic client registration as a public client (no secret).
pub fn register_client(
    http: &dyn HttpTransport,
    server: &AuthServer,
    redirect_uri: &str,
) -> ConnectorResult<String> {
    let url = server
        .registration_endpoint
        .as_deref()
        .ok_or_else(|| ConnectorError::Unsupported("这个服务不支持自动注册客户端".into()))?;
    let body = json!({
        "client_name": "FULI",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    });
    let resp = http.send(&HttpRequest {
        method: "POST",
        url: url.to_string(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Accept".into(), "application/json".into()),
        ],
        body: Some(body.to_string()),
        timeout: HTTP_TIMEOUT,
    })?;
    let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
    v.get("client_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ConnectorError::Other(format!("注册客户端失败 ({})", resp.status)))
}

pub fn authorization_url(
    server: &AuthServer,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
) -> String {
    let scope = server.scopes.join(" ");
    let mut pairs = vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("resource", server.resource.as_str()),
    ];
    if !scope.is_empty() {
        pairs.push(("scope", scope.as_str()));
    }
    let sep = if server.authorization_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    format!(
        "{}{sep}{}",
        server.authorization_endpoint,
        form_encode(&pairs)
    )
}

fn token_request(
    http: &dyn HttpTransport,
    token_endpoint: &str,
    form: &[(&str, &str)],
) -> ConnectorResult<Value> {
    let resp = http.send(&HttpRequest {
        method: "POST",
        url: token_endpoint.to_string(),
        headers: vec![
            (
                "Content-Type".into(),
                "application/x-www-form-urlencoded".into(),
            ),
            ("Accept".into(), "application/json".into()),
        ],
        body: Some(form_encode(form)),
        timeout: HTTP_TIMEOUT,
    })?;
    let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
    if let Some(err) = v.get("error").and_then(Value::as_str) {
        return Err(match err {
            "invalid_grant" | "invalid_client" | "unauthorized_client" => {
                ConnectorError::Auth(err.to_string())
            }
            "temporarily_unavailable" => ConnectorError::Offline(err.to_string()),
            _ => ConnectorError::Other(err.to_string()),
        });
    }
    if resp.status >= 400 || v.get("access_token").is_none() {
        return Err(ConnectorError::Other(format!(
            "换取令牌失败 ({})",
            resp.status
        )));
    }
    Ok(v)
}

fn token_from(
    v: &Value,
    client_id: &str,
    server_token: &str,
    resource: &str,
    prev_refresh: Option<String>,
) -> StoredToken {
    StoredToken {
        access_token: v["access_token"].as_str().unwrap_or_default().to_string(),
        refresh_token: v
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(prev_refresh),
        expires_at: v
            .get("expires_in")
            .and_then(Value::as_u64)
            .map(|s| unix_now() + s),
        client_id: client_id.to_string(),
        token_endpoint: server_token.to_string(),
        resource: resource.to_string(),
    }
}

pub fn exchange_code(
    http: &dyn HttpTransport,
    server: &AuthServer,
    client_id: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
) -> ConnectorResult<StoredToken> {
    let v = token_request(
        http,
        &server.token_endpoint,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
            ("resource", server.resource.as_str()),
        ],
    )?;
    Ok(token_from(
        &v,
        client_id,
        &server.token_endpoint,
        &server.resource,
        None,
    ))
}

/// Refresh (refresh tokens rotate: persist the returned token before the next call).
pub fn refresh(http: &dyn HttpTransport, token: &StoredToken) -> ConnectorResult<StoredToken> {
    let rt = token
        .refresh_token
        .as_deref()
        .ok_or_else(|| ConnectorError::Auth("no refresh token".into()))?;
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", rt),
        ("client_id", token.client_id.as_str()),
    ];
    if !token.resource.is_empty() {
        form.push(("resource", token.resource.as_str()));
    }
    let v = token_request(http, &token.token_endpoint, &form)?;
    Ok(token_from(
        &v,
        &token.client_id,
        &token.token_endpoint,
        &token.resource,
        token.refresh_token.clone(),
    ))
}

/// One-shot loopback listener for the authorization redirect.
pub struct LoopbackRedirect {
    listener: TcpListener,
    pub redirect_uri: String,
}

impl LoopbackRedirect {
    pub fn bind() -> ConnectorResult<Self> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| ConnectorError::Other(e.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|e| ConnectorError::Other(e.to_string()))?
            .port();
        Ok(Self {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}/callback"),
        })
    }

    /// Wait for the browser to come back; checks `state`, `error` and (if given) `iss`.
    pub fn wait_for_code(
        &self,
        expected_state: &str,
        expected_issuer: Option<&str>,
        timeout: Duration,
    ) -> ConnectorResult<String> {
        self.listener
            .set_nonblocking(true)
            .map_err(|e| ConnectorError::Other(e.to_string()))?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = handle_redirect(stream, expected_state, expected_issuer) {
                        return result;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(ConnectorError::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(ConnectorError::Other(e.to_string())),
            }
        }
    }
}

fn handle_redirect(
    stream: TcpStream,
    expected_state: &str,
    expected_issuer: Option<&str>,
) -> Option<ConnectorResult<String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let target = line.split_whitespace().nth(1)?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != "/callback" {
        respond(stream, 404, "Not found");
        return None; // e.g. favicon; keep waiting
    }
    let params = parse_query(query);
    let get = |k: &str| {
        params
            .iter()
            .find(|(pk, _)| pk == k)
            .map(|(_, v)| v.as_str())
    };
    let result = if let Some(err) = get("error") {
        Err(ConnectorError::Auth(err.to_string()))
    } else if get("state") != Some(expected_state) {
        Err(ConnectorError::Auth("state mismatch".into()))
    } else if let (Some(exp), Some(iss)) = (expected_issuer, get("iss"))
        && exp.trim_end_matches('/') != iss.trim_end_matches('/')
    {
        Err(ConnectorError::Auth("issuer mismatch".into()))
    } else {
        get("code")
            .map(str::to_string)
            .ok_or_else(|| ConnectorError::Auth("missing code".into()))
    };
    let page = if result.is_ok() {
        "授权完成，可以回到 FULI 了。"
    } else {
        "授权没有完成，请回到 FULI 重试。"
    };
    respond(stream, 200, page);
    Some(result)
}

fn respond(mut stream: TcpStream, status: u16, text: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>FULI</title><p style=\"font:16px system-ui;margin:40px\">{text}</p>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status} OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Full interactive flow. `open_browser` is supplied by the UI (it opens the URL with
/// the system browser). Blocks until the redirect arrives or `timeout` passes.
pub fn authorize_interactive(
    http: Arc<dyn HttpTransport>,
    mcp_endpoint: &str,
    open_browser: &dyn Fn(&str) -> bool,
    timeout: Duration,
) -> ConnectorResult<StoredToken> {
    let server = discover(http.as_ref(), mcp_endpoint, None)?;
    let loopback = LoopbackRedirect::bind()?;
    let client_id = register_client(http.as_ref(), &server, &loopback.redirect_uri)?;
    let (verifier, challenge) = pkce_pair();
    let state = random_state();
    let url = authorization_url(
        &server,
        &client_id,
        &loopback.redirect_uri,
        &challenge,
        &state,
    );
    if !open_browser(&url) {
        return Err(ConnectorError::Other("打不开浏览器".into()));
    }
    let code = loopback.wait_for_code(&state, Some(&server.issuer), timeout)?;
    exchange_code(
        http.as_ref(),
        &server,
        &client_id,
        &loopback.redirect_uri,
        &code,
        &verifier,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::ScriptedTransport;

    #[test]
    fn pkce_matches_rfc7636_example() {
        // RFC 7636 Appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (v, c) = pkce_pair();
        assert_eq!(v.len(), 43);
        assert_eq!(pkce_challenge(&v), c);
    }

    fn scripted_discovery(t: &ScriptedTransport) {
        t.push_json(
            200,
            json!({"resource":"https://mcp.notion.com/mcp","authorization_servers":["https://mcp.notion.com"]}),
            &[],
        );
        t.push_json(
            200,
            json!({"issuer":"https://mcp.notion.com",
                   "authorization_endpoint":"https://mcp.notion.com/authorize",
                   "token_endpoint":"https://mcp.notion.com/token",
                   "registration_endpoint":"https://mcp.notion.com/register",
                   "code_challenge_methods_supported":["S256"]}),
            &[],
        );
    }

    #[test]
    fn discovery_registration_url_and_exchange_follow_the_spec() {
        let t = ScriptedTransport::default();
        scripted_discovery(&t);
        let hint = r#"Bearer resource_metadata="https://mcp.notion.com/.well-known/oauth-protected-resource/mcp""#;
        let server = discover(&t, "https://mcp.notion.com/mcp", Some(hint)).unwrap();
        assert_eq!(server.token_endpoint, "https://mcp.notion.com/token");
        assert_eq!(
            t.seen.lock().unwrap()[0].url,
            "https://mcp.notion.com/.well-known/oauth-protected-resource/mcp"
        );
        assert_eq!(
            t.seen.lock().unwrap()[1].url,
            "https://mcp.notion.com/.well-known/oauth-authorization-server"
        );

        t.push_json(201, json!({"client_id":"cid-1"}), &[]);
        let cid = register_client(&t, &server, "http://127.0.0.1:9/callback").unwrap();
        assert_eq!(cid, "cid-1");
        let reg_body = t.seen.lock().unwrap()[2].body.clone().unwrap();
        assert!(reg_body.contains("\"token_endpoint_auth_method\":\"none\""));

        let url = authorization_url(&server, &cid, "http://127.0.0.1:9/callback", "CH", "ST");
        assert!(
            url.starts_with("https://mcp.notion.com/authorize?response_type=code&client_id=cid-1")
        );
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("resource=https%3A%2F%2Fmcp.notion.com%2Fmcp"));

        t.push_json(
            200,
            json!({"access_token":"at","refresh_token":"rt","expires_in":3600}),
            &[],
        );
        let tok = exchange_code(
            &t,
            &server,
            &cid,
            "http://127.0.0.1:9/callback",
            "code",
            "ver",
        )
        .unwrap();
        assert_eq!(tok.access_token, "at");
        let form = t.seen.lock().unwrap()[3].body.clone().unwrap();
        assert!(
            form.contains("code_verifier=ver") && form.contains("grant_type=authorization_code")
        );
        assert!(
            !format!("{tok:?}").contains("at\""),
            "debug output is redacted"
        );

        // Round trip through the keychain format; bare tokens still parse.
        assert_eq!(StoredToken::from_secret(&tok.to_secret()), tok);
        assert_eq!(
            StoredToken::from_secret("raw-bearer").access_token,
            "raw-bearer"
        );
    }

    #[test]
    fn refresh_rotates_and_invalid_grant_means_reauthorize() {
        let t = ScriptedTransport::default();
        let tok = StoredToken {
            access_token: "old".into(),
            refresh_token: Some("rt1".into()),
            expires_at: Some(unix_now() + 10),
            client_id: "c".into(),
            token_endpoint: "https://a/token".into(),
            resource: "https://a/mcp".into(),
        };
        assert!(tok.needs_refresh(unix_now()));
        t.push_json(
            200,
            json!({"access_token":"new","refresh_token":"rt2","expires_in":28800}),
            &[],
        );
        let fresh = refresh(&t, &tok).unwrap();
        assert_eq!(fresh.refresh_token.as_deref(), Some("rt2"));
        assert!(!fresh.needs_refresh(unix_now()));
        t.push_json(400, json!({"error":"invalid_grant"}), &[]);
        assert!(matches!(refresh(&t, &fresh), Err(ConnectorError::Auth(_))));
    }

    #[test]
    fn discovery_refuses_servers_without_s256() {
        let t = ScriptedTransport::default();
        t.push_raw(404, "", &[]);
        t.push_raw(404, "", &[]);
        t.push_json(
            200,
            json!({"issuer":"https://x","authorization_endpoint":"https://x/a","token_endpoint":"https://x/t",
                   "code_challenge_methods_supported":["plain"]}),
            &[],
        );
        assert!(matches!(
            discover(&t, "https://x/mcp", None),
            Err(ConnectorError::Unsupported(_))
        ));
    }

    #[test]
    fn loopback_accepts_matching_state_and_rejects_mismatch() {
        let lb = LoopbackRedirect::bind().unwrap();
        let addr = lb
            .redirect_uri
            .trim_start_matches("http://")
            .trim_end_matches("/callback")
            .to_string();
        let a = addr.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let mut s = TcpStream::connect(&a).unwrap();
            write!(s, "GET /favicon.ico HTTP/1.1\r\n\r\n").unwrap();
            let mut s = TcpStream::connect(&a).unwrap();
            write!(
                s,
                "GET /callback?code=abc&state=S1&iss=https%3A%2F%2Fmcp.notion.com HTTP/1.1\r\n\r\n"
            )
            .unwrap();
        });
        let code = lb
            .wait_for_code("S1", Some("https://mcp.notion.com"), Duration::from_secs(3))
            .unwrap();
        assert_eq!(code, "abc");
        h.join().unwrap();

        let lb = LoopbackRedirect::bind().unwrap();
        let a = lb
            .redirect_uri
            .trim_start_matches("http://")
            .trim_end_matches("/callback")
            .to_string();
        let h = std::thread::spawn(move || {
            let mut s = TcpStream::connect(&a).unwrap();
            write!(s, "GET /callback?code=abc&state=EVIL HTTP/1.1\r\n\r\n").unwrap();
        });
        assert!(matches!(
            lb.wait_for_code("S1", None, Duration::from_secs(3)),
            Err(ConnectorError::Auth(_))
        ));
        h.join().unwrap();
    }
}
