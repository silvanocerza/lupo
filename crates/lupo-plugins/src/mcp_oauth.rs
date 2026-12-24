//! OAuth 2.1 authorization for MCP's streamable HTTP transport.
//!
//! Implements the flow the 2026-07-28 specification requires for HTTP servers:
//! a `401` with a `WWW-Authenticate` challenge → protected-resource metadata
//! (RFC 9728) → authorization-server metadata (RFC 8414 or OIDC) → client
//! registration → PKCE authorization code → token exchange, with refresh and
//! an on-disk token store. Dynamic Client Registration is preferred over
//! Client ID Metadata Documents only because Lupo cannot host a client-id URL.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lupo_core::McpServer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// How long the browser is given to complete authorization.
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

/// Errors from the authorization flow.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// The server's metadata or the flow was malformed.
    #[error("authorization: {0}")]
    Protocol(String),
    /// A network request failed.
    #[error("authorization transport: {0}")]
    Transport(String),
    /// The user or authorization server refused.
    #[error("authorization denied: {0}")]
    Denied(String),
}

/// Tokens for one server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    /// The bearer access token.
    pub access_token: String,
    /// The refresh token, when issued.
    pub refresh_token: Option<String>,
    /// Unix seconds at which the access token expires.
    pub expires_at: Option<u64>,
    /// The authorization server issuer the tokens came from.
    pub issuer: String,
    /// The client id used.
    pub client_id: String,
    /// The token endpoint, for refresh.
    pub token_endpoint: String,
    /// The granted scopes.
    pub scope: Option<String>,
}

impl Tokens {
    /// Whether the access token is expired (or within 30s of expiring).
    pub fn is_expired(&self) -> bool {
        self.expires_at.is_some_and(|at| now() + 30 >= at)
    }
}

/// The current time in Unix seconds.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// The on-disk token store: `<config>/mcp-oauth/<server>.json`, mode `0600`.
pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    /// A store for one server.
    pub fn new(config_dir: &Path, server: &str) -> Self {
        Self {
            path: config_dir.join("mcp-oauth").join(format!("{server}.json")),
        }
    }

    /// Load the stored tokens, if any.
    pub fn load(&self) -> Option<Tokens> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Persist tokens, creating the directory and restricting permissions.
    pub fn save(&self, tokens: &Tokens) -> Result<(), AuthError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| AuthError::Transport(err.to_string()))?;
        }
        let text = serde_json::to_string_pretty(tokens)
            .map_err(|err| AuthError::Transport(err.to_string()))?;
        std::fs::write(&self.path, text).map_err(|err| AuthError::Transport(err.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

/// A parsed `WWW-Authenticate: Bearer` challenge.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Challenge {
    /// The protected-resource metadata URL.
    pub resource_metadata: Option<String>,
    /// The scopes the server requires for this request.
    pub scope: Option<String>,
    /// The challenge error, such as `insufficient_scope`.
    pub error: Option<String>,
}

/// Parse `resource_metadata`, `scope`, and `error` out of a `Bearer` challenge.
pub fn parse_challenge(header: &str) -> Challenge {
    let mut challenge = Challenge::default();
    for part in header.split(',') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let key = key
            .split_whitespace()
            .last()
            .unwrap_or(key)
            .to_ascii_lowercase();
        let value = value.trim().trim_matches('"').to_string();
        match key.as_str() {
            "resource_metadata" => challenge.resource_metadata = Some(value),
            "scope" => challenge.scope = Some(value),
            "error" => challenge.error = Some(value),
            _ => {}
        }
    }
    challenge
}

/// The union of two space-separated scope lists.
pub fn union_scope(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let mut scopes: Vec<String> = Vec::new();
    for list in [a, b].into_iter().flatten() {
        for scope in list.split_whitespace() {
            if !scopes.iter().any(|existing| existing == scope) {
                scopes.push(scope.to_string());
            }
        }
    }
    (!scopes.is_empty()).then(|| scopes.join(" "))
}

/// An authorization in progress, waiting for the browser redirect.
pub struct Pending {
    /// The URL to open in the browser.
    pub url: String,
    verifier: String,
    state: String,
    redirect_uri: String,
    client_id: String,
    resource: String,
    scope: String,
    issuer: String,
    token_endpoint: String,
    listener: TcpListener,
}

/// Begin the authorization-code flow, up to the browser redirect.
pub async fn begin(
    config: &McpServer,
    challenge: &Challenge,
    extra_scope: Option<&str>,
) -> Result<Pending, AuthError> {
    let resource = config.url.clone().unwrap_or_default();
    let metadata_url = challenge.resource_metadata.clone().unwrap_or_else(|| {
        format!(
            "{}/.well-known/oauth-protected-resource",
            resource.trim_end_matches('/')
        )
    });
    let metadata = fetch_json(&metadata_url).await?;
    let issuer = metadata
        .get("authorization_servers")
        .and_then(Value::as_array)
        .and_then(|servers| servers.first())
        .and_then(Value::as_str)
        .ok_or_else(|| AuthError::Protocol("no authorization server advertised".into()))?
        .trim_end_matches('/')
        .to_string();

    let asm = authorization_server_metadata(&issuer).await?;
    let authorization_endpoint = endpoint(&asm, "authorization_endpoint")?;
    let token_endpoint = endpoint(&asm, "token_endpoint")?;
    let scope = scope_for(config, challenge, &metadata, extra_scope);

    // A loopback redirect needs the client id up front for registration.
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|err| AuthError::Transport(err.to_string()))?;
    let port = listener
        .local_addr()
        .map_err(|err| AuthError::Transport(err.to_string()))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let client_id = match config.client_id.clone() {
        Some(client_id) => client_id,
        None => register(&asm, &redirect_uri).await?,
    };

    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = uuid::Uuid::new_v4().simple().to_string();

    let mut url = format!(
        "{authorization_endpoint}?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}&resource={}",
        encode(&client_id),
        encode(&redirect_uri),
        encode(&code_challenge),
        encode(&state),
        encode(&resource),
    );
    if !scope.is_empty() {
        url.push_str(&format!("&scope={}", encode(&scope)));
    }

    Ok(Pending {
        url,
        verifier,
        state,
        redirect_uri,
        client_id,
        resource,
        scope,
        issuer,
        token_endpoint,
        listener,
    })
}

/// Wait for the browser redirect and exchange the code for tokens.
pub async fn finish(pending: Pending) -> Result<Tokens, AuthError> {
    let Pending {
        verifier,
        state,
        redirect_uri,
        client_id,
        resource,
        scope,
        issuer,
        token_endpoint,
        listener,
        ..
    } = pending;
    let (code, callback_issuer) = wait_for_callback(listener, &state, CALLBACK_TIMEOUT).await?;
    if let Some(iss) = callback_issuer
        && iss.trim_end_matches('/') != issuer
    {
        return Err(AuthError::Denied(format!(
            "issuer mismatch: expected {issuer}, got {iss}"
        )));
    }

    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("client_id", client_id.as_str()),
        ("code_verifier", verifier.as_str()),
        ("resource", resource.as_str()),
    ];
    let value = post_form(&token_endpoint, &form).await?;
    tokens_from(value, &issuer, &client_id, &token_endpoint, &scope)
}

/// Run the whole flow: open the browser, wait, exchange, and store.
pub async fn authorize(
    server: &str,
    config: &McpServer,
    store: &TokenStore,
    challenge: &Challenge,
    extra_scope: Option<&str>,
) -> Result<Tokens, AuthError> {
    let pending = begin(config, challenge, extra_scope).await?;
    tracing::info!(server = %server, "authorize MCP server in the browser");
    tracing::info!("{}", pending.url);
    open_browser(&pending.url);
    let tokens = finish(pending).await?;
    store.save(&tokens)?;
    Ok(tokens)
}

/// Exchange a refresh token for a new access token.
pub async fn refresh(tokens: &Tokens, config: &McpServer) -> Result<Tokens, AuthError> {
    let resource = config.url.clone().unwrap_or_default();
    let refresh_token = tokens
        .refresh_token
        .clone()
        .ok_or_else(|| AuthError::Protocol("no refresh token".into()))?;
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token.as_str()),
        ("client_id", tokens.client_id.as_str()),
        ("resource", resource.as_str()),
    ];
    let value = post_form(&tokens.token_endpoint, &form).await?;
    tokens_from(
        value,
        &tokens.issuer,
        &tokens.client_id,
        &tokens.token_endpoint,
        tokens.scope.as_deref().unwrap_or(""),
    )
}

/// Fetch the authorization server metadata (RFC 8414, then OIDC).
async fn authorization_server_metadata(issuer: &str) -> Result<Value, AuthError> {
    let base = issuer.trim_end_matches('/');
    for candidate in [
        format!("{base}/.well-known/oauth-authorization-server"),
        format!("{base}/.well-known/openid-configuration"),
    ] {
        if let Ok(value) = fetch_json(&candidate).await {
            return Ok(value);
        }
    }
    Err(AuthError::Protocol(format!(
        "no authorization server metadata at {base}"
    )))
}

/// A required endpoint from authorization server metadata.
fn endpoint(metadata: &Value, field: &str) -> Result<String, AuthError> {
    metadata
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| AuthError::Protocol(format!("authorization server has no `{field}`")))
}

/// The scope to request: configured, else the challenge, else the resource's,
/// plus any step-up scopes.
fn scope_for(
    config: &McpServer,
    challenge: &Challenge,
    metadata: &Value,
    extra: Option<&str>,
) -> String {
    let mut scopes: Vec<String> = if !config.scopes.is_empty() {
        config.scopes.clone()
    } else if let Some(scope) = &challenge.scope {
        scope.split_whitespace().map(str::to_string).collect()
    } else {
        metadata
            .get("scopes_supported")
            .and_then(Value::as_array)
            .map(|scopes| {
                scopes
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    if let Some(extra) = extra {
        for scope in extra.split_whitespace() {
            if !scopes.iter().any(|existing| existing == scope) {
                scopes.push(scope.to_string());
            }
        }
    }
    scopes.join(" ")
}

/// Register a public client dynamically (deprecated, but the only option here).
async fn register(metadata: &Value, redirect_uri: &str) -> Result<String, AuthError> {
    let endpoint = endpoint(metadata, "registration_endpoint")?;
    let body = json!({
        "client_name": "Lupo",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    });
    let value = post_json(&endpoint, &body).await?;
    value
        .get("client_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| AuthError::Protocol("registration returned no client_id".into()))
}

/// Build [`Tokens`] from a token endpoint response.
fn tokens_from(
    value: Value,
    issuer: &str,
    client_id: &str,
    token_endpoint: &str,
    scope: &str,
) -> Result<Tokens, AuthError> {
    let access_token = value
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| AuthError::Protocol("token response has no access_token".into()))?
        .to_string();
    let expires_at = value
        .get("expires_in")
        .and_then(Value::as_u64)
        .map(|seconds| now() + seconds);
    Ok(Tokens {
        access_token,
        refresh_token: value
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_string),
        expires_at,
        issuer: issuer.to_string(),
        client_id: client_id.to_string(),
        token_endpoint: token_endpoint.to_string(),
        scope: (!scope.is_empty()).then(|| scope.to_string()),
    })
}

/// Wait for the browser redirect carrying the authorization code.
async fn wait_for_callback(
    listener: TcpListener,
    state: &str,
    timeout: Duration,
) -> Result<(String, Option<String>), AuthError> {
    let accept = async {
        let (mut socket, _) = listener
            .accept()
            .await
            .map_err(|err| AuthError::Transport(err.to_string()))?;
        let mut buffer = vec![0u8; 8192];
        let read = socket
            .read(&mut buffer)
            .await
            .map_err(|err| AuthError::Transport(err.to_string()))?;
        let request = String::from_utf8_lossy(&buffer[..read]).to_string();
        let line = request.lines().next().unwrap_or("");
        let query = line
            .split_whitespace()
            .nth(1)
            .and_then(|target| target.split_once('?'))
            .map(|(_, query)| query.to_string())
            .unwrap_or_default();
        let params = parse_query(&query);
        let body = "<html><body><h1>Authorization complete</h1>You can close this window and return to Lupo.</body></html>";
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        Ok::<_, AuthError>(params)
    };

    let params = tokio::time::timeout(timeout, accept)
        .await
        .map_err(|_| AuthError::Protocol("authorization timed out".into()))??;
    if let Some(error) = params.get("error") {
        return Err(AuthError::Denied(error.clone()));
    }
    if params.get("state").map(String::as_str) != Some(state) {
        return Err(AuthError::Denied("state did not match".into()));
    }
    let code = params
        .get("code")
        .cloned()
        .ok_or_else(|| AuthError::Protocol("no authorization code".into()))?;
    Ok((code, params.get("iss").cloned()))
}

/// Parse a query string into percent-decoded pairs.
fn parse_query(query: &str) -> std::collections::BTreeMap<String, String> {
    let mut params = std::collections::BTreeMap::new();
    for pair in query.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            params.insert(decode(key), decode(value));
        }
    }
    params
}

/// Percent-encode a query value.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Percent-decode a query value.
fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Open `url` in the system browser, ignoring failure (the URL is logged too).
fn open_browser(url: &str) {
    let url = url.to_string();
    tokio::spawn(async move {
        let mut command = if cfg!(target_os = "macos") {
            tokio::process::Command::new("open")
        } else if cfg!(target_os = "windows") {
            let mut command = tokio::process::Command::new("cmd");
            command.args(["/C", "start", ""]);
            command
        } else {
            tokio::process::Command::new("xdg-open")
        };
        let _ = command.arg(&url).status().await;
    });
}

/// GET a JSON document.
async fn fetch_json(url: &str) -> Result<Value, AuthError> {
    let response = reqwest::get(url)
        .await
        .map_err(|err| AuthError::Transport(err.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|err| AuthError::Transport(err.to_string()))?;
    if !status.is_success() {
        return Err(AuthError::Transport(format!("HTTP {status} for {url}")));
    }
    serde_json::from_str(&text).map_err(|err| AuthError::Protocol(err.to_string()))
}

/// POST a JSON document and read the JSON response.
async fn post_json(url: &str, body: &Value) -> Result<Value, AuthError> {
    let response = reqwest::Client::new()
        .post(url)
        .json(body)
        .send()
        .await
        .map_err(|err| AuthError::Transport(err.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|err| AuthError::Transport(err.to_string()))?;
    if !status.is_success() {
        return Err(AuthError::Transport(format!("HTTP {status} for {url}")));
    }
    serde_json::from_str(&text).map_err(|err| AuthError::Protocol(err.to_string()))
}

/// POST an `application/x-www-form-urlencoded` body and read the JSON response.
async fn post_form(url: &str, form: &[(&str, &str)]) -> Result<Value, AuthError> {
    let response = reqwest::Client::new()
        .post(url)
        .form(form)
        .send()
        .await
        .map_err(|err| AuthError::Transport(err.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|err| AuthError::Transport(err.to_string()))?;
    if !status.is_success() {
        return Err(AuthError::Transport(format!("HTTP {status} for {url}")));
    }
    serde_json::from_str(&text).map_err(|err| AuthError::Protocol(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_bearer_challenge() {
        let challenge = parse_challenge(
            "Bearer resource_metadata=\"https://mcp.example.com/.well-known/oauth-protected-resource\", scope=\"files:read\"",
        );
        assert_eq!(
            challenge.resource_metadata.as_deref(),
            Some("https://mcp.example.com/.well-known/oauth-protected-resource")
        );
        assert_eq!(challenge.scope.as_deref(), Some("files:read"));
    }

    #[test]
    fn encodes_and_decodes_query_values() {
        assert_eq!(encode("a b/c:d"), "a%20b%2Fc%3Ad");
        assert_eq!(decode("a%20b%2Fc%3Ad"), "a b/c:d");
        assert_eq!(decode("hello+world"), "hello world");
    }

    #[test]
    fn pkce_challenge_is_s256_base64url() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn tokens_report_expiry() {
        let mut tokens = Tokens {
            access_token: "a".into(),
            refresh_token: None,
            expires_at: None,
            issuer: "https://as.example".into(),
            client_id: "c".into(),
            token_endpoint: "https://as.example/token".into(),
            scope: None,
        };
        assert!(!tokens.is_expired());
        tokens.expires_at = Some(now() - 1);
        assert!(tokens.is_expired());
    }

    #[test]
    fn parses_step_up_challenges() {
        let challenge =
            parse_challenge("Bearer error=\"insufficient_scope\", scope=\"files:write\"");
        assert_eq!(challenge.error.as_deref(), Some("insufficient_scope"));
        assert_eq!(challenge.scope.as_deref(), Some("files:write"));
        assert_eq!(
            union_scope(Some("files:read"), Some("files:write files:read")).as_deref(),
            Some("files:read files:write")
        );
    }

    /// A tiny authorization server for the end-to-end flow.
    struct Fixture {
        addr: std::net::SocketAddr,
        handle: tokio::task::JoinHandle<()>,
    }

    impl Fixture {
        async fn start() -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let issuer = format!("http://{addr}");
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let issuer = issuer.clone();
                    tokio::spawn(async move {
                        let _ = serve(&mut socket, &issuer).await;
                    });
                }
            });
            Self { addr, handle }
        }
    }

    async fn serve(socket: &mut tokio::net::TcpStream, issuer: &str) -> std::io::Result<()> {
        let mut buffer = vec![0u8; 16384];
        let read = socket.read(&mut buffer).await?;
        let request = String::from_utf8_lossy(&buffer[..read]).to_string();
        let request_line = request.lines().next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let (path, query) = target
            .split_once('?')
            .map_or((target, ""), |(path, query)| (path, query));
        let response = match (method, path) {
            ("GET", "/.well-known/oauth-protected-resource") => {
                json_response(&json!({ "authorization_servers": [issuer] }))
            }
            ("GET", "/.well-known/oauth-authorization-server") => json_response(&json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "registration_endpoint": format!("{issuer}/register"),
            })),
            ("POST", "/register") => json_response(&json!({ "client_id": "test-client" })),
            ("GET", "/authorize") => {
                let params = parse_query(query);
                let redirect = params.get("redirect_uri").cloned().unwrap_or_default();
                let state = params.get("state").cloned().unwrap_or_default();
                format!(
                    "HTTP/1.1 302 Found\r\nlocation: {redirect}?code=test-code&state={state}&iss={issuer}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                )
            }
            ("POST", "/token") => json_response(&json!({
                "access_token": "at",
                "refresh_token": "rt",
                "expires_in": 3600,
                "scope": "files:read"
            })),
            _ => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                .to_string(),
        };
        socket.write_all(response.as_bytes()).await?;
        Ok(())
    }

    fn json_response(value: &Value) -> String {
        let body = value.to_string();
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn completes_the_authorization_code_flow() {
        let fixture = Fixture::start().await;
        let issuer = format!("http://{}", fixture.addr);
        let config = McpServer {
            url: Some(issuer.clone()),
            ..McpServer::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::new(dir.path(), "test");
        let challenge = Challenge {
            resource_metadata: Some(format!(
                "http://{}/.well-known/oauth-protected-resource",
                fixture.addr
            )),
            scope: Some("files:read".into()),
            error: None,
        };

        let pending = begin(&config, &challenge, None).await.unwrap();
        assert!(pending.url.contains("code_challenge_method=S256"));

        // Act as the browser: reqwest follows the AS redirect to the loopback
        // callback, which `finish` is waiting on.
        let url = pending.url.clone();
        tokio::spawn(async move {
            let _ = reqwest::Client::new().get(url).send().await;
        });

        let tokens = finish(pending).await.unwrap();
        assert_eq!(tokens.access_token, "at");
        assert_eq!(tokens.client_id, "test-client");
        store.save(&tokens).unwrap();
        assert_eq!(store.load().unwrap().refresh_token.as_deref(), Some("rt"));
        fixture.handle.abort();
    }
}
