//! Devdy Browser CDP gateway (plan §4.2): axum on `127.0.0.1:0`, bound once per
//! app lifetime.
//!
//! - `GET /cdp/json/version[/]` (valid `X-Devdy-Browser` token) → lazy launch,
//!   Chrome's version JSON with `webSocketDebuggerUrl` pointing back here.
//! - `WS /cdp/devtools/browser` → one upstream WS to Chrome per client; every
//!   frame goes through `scope::Scope` (ticked every 250 ms).
//! - Host must be `127.0.0.1:<port>`, any non-empty Origin is rejected, tokens
//!   compared in constant time; revocation closes the run's sockets.
//! - Never logs payloads or tokens.

use super::manager::Manager;
use super::ownership::now_ms;
use super::rewrite::{BrowserEndpoint, TOKEN_HEADER};
use super::scope::{Action, Scope, ScopeConfig};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde_json::Value;
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const TICK: Duration = Duration::from_millis(250);
const MAX_MESSAGE: usize = 256 << 20;
/// A client that doesn't take a frame for this long is dropped (the relay loop
/// must keep ticking timeouts and honoring revocation).
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// `base64url(HMAC-SHA256(secret, run_id))[..22]`: deterministic per run within
/// an app lifetime, so the MCP config and `WarmKey` stay stable across resumes.
pub fn derive_token(secret: &[u8], run_id: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac takes any key length");
    mac.update(run_id.as_bytes());
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    b64[..22].to_string()
}

/// Constant-time string equality (length leaks only).
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    Host,
    Origin,
    Token,
}

/// Request checks shared by the HTTP and WS routes. Returns the run id.
pub fn check_request(
    host: Option<&str>,
    origin: Option<&str>,
    token: Option<&str>,
    port: u16,
    tokens: &HashMap<String, String>,
) -> Result<String, Denied> {
    if host != Some(format!("127.0.0.1:{port}").as_str()) {
        return Err(Denied::Host);
    }
    if origin.is_some_and(|o| !o.trim().is_empty()) {
        return Err(Denied::Origin);
    }
    let token = token
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or(Denied::Token)?;
    // Compare against every entry so timing doesn't depend on which matched.
    let mut found: Option<&String> = None;
    for (t, run) in tokens {
        if ct_eq(t, token) {
            found = Some(run);
        }
    }
    found.cloned().ok_or(Denied::Token)
}

/// Whether `run_id` still holds a token (re-checked once a connection is
/// registered: a revocation between the request check and the registration
/// would otherwise miss the new socket).
pub fn still_authorized(tokens: &HashMap<String, String>, run_id: &str) -> bool {
    tokens.values().any(|r| r == run_id)
}

/// Rewrite Chrome's `/json/version` for a client of the gateway.
pub fn rewrite_version(mut v: Value, gateway_port: u16) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.insert(
            "webSocketDebuggerUrl".into(),
            Value::String(format!(
                "ws://127.0.0.1:{gateway_port}/cdp/devtools/browser"
            )),
        );
    }
    v
}

struct Conn {
    run_id: String,
    cancel: CancellationToken,
}

struct Inner {
    port: u16,
    shared: Arc<GwShared>,
}

pub struct GwShared {
    port: u16,
    tokens: Mutex<HashMap<String, String>>,
    conns: Mutex<HashMap<u64, Conn>>,
    next_conn: std::sync::atomic::AtomicU64,
    manager: Manager,
    live: Arc<ScopeConfig>,
}

pub struct Gateway {
    secret: [u8; 32],
    inner: tokio::sync::OnceCell<Inner>,
    manager: Manager,
    /// Isolation / focus settings, updated in place (see `browser::on_setting_changed`).
    pub live: Arc<ScopeConfig>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Gateway {
    pub fn new(manager: Manager) -> Self {
        let mut secret = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut secret);
        Self {
            secret,
            inner: tokio::sync::OnceCell::new(),
            manager,
            live: Arc::new(ScopeConfig::default()),
        }
    }

    async fn bound(&self) -> Result<&Inner, String> {
        self.inner
            .get_or_try_init(|| async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|e| format!("cannot bind browser gateway: {e}"))?;
                let port = listener.local_addr().map_err(|e| e.to_string())?.port();
                let shared = Arc::new(GwShared {
                    port,
                    tokens: Mutex::new(HashMap::new()),
                    conns: Mutex::new(HashMap::new()),
                    next_conn: Default::default(),
                    manager: self.manager.clone(),
                    live: self.live.clone(),
                });
                let app = router(shared.clone());
                tauri::async_runtime::spawn(async move {
                    let _ = axum::serve(listener, app).await;
                });
                tracing::info!(event = "browser_gateway_bound", port);
                Ok::<_, String>(Inner { port, shared })
            })
            .await
    }

    /// Endpoint for a run (binds the gateway on first use; never launches Chrome).
    pub async fn endpoint_for_run(&self, run_id: &str) -> Result<BrowserEndpoint, String> {
        let inner = self.bound().await?;
        let token = derive_token(&self.secret, run_id);
        lock(&inner.shared.tokens).insert(token.clone(), run_id.to_string());
        Ok(BrowserEndpoint {
            url: format!("http://127.0.0.1:{}/cdp", inner.port),
            token,
        })
    }

    /// Revoke a run's token and close its sockets.
    pub fn revoke_run(&self, run_id: &str) {
        let Some(inner) = self.inner.get() else {
            return;
        };
        lock(&inner.shared.tokens).retain(|_, r| r != run_id);
        for c in lock(&inner.shared.conns)
            .values()
            .filter(|c| c.run_id == run_id)
        {
            c.cancel.cancel();
        }
    }

    /// Revoke every token and close every socket (Devdy Browser disabled).
    pub fn revoke_all(&self) {
        let Some(inner) = self.inner.get() else {
            return;
        };
        lock(&inner.shared.tokens).clear();
        self.close_all();
    }

    /// Close every socket, keeping tokens (isolation switched: playwright
    /// reconnects under the new mode).
    pub fn close_all(&self) {
        let Some(inner) = self.inner.get() else {
            return;
        };
        for c in lock(&inner.shared.conns).values() {
            c.cancel.cancel();
        }
    }
}

fn router(shared: Arc<GwShared>) -> Router {
    Router::new()
        .route("/cdp/json/version", get(version))
        .route("/cdp/json/version/", get(version))
        .route("/cdp/devtools/browser", get(ws_browser))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .with_state(shared)
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

fn authorize(s: &GwShared, h: &HeaderMap) -> Result<String, StatusCode> {
    let tokens = lock(&s.tokens).clone();
    check_request(
        header(h, "host"),
        header(h, "origin"),
        header(h, TOKEN_HEADER),
        s.port,
        &tokens,
    )
    .map_err(|d| {
        tracing::debug!(event = "browser_gateway_denied", why = ?d);
        match d {
            Denied::Token => StatusCode::UNAUTHORIZED,
            Denied::Host | Denied::Origin => StatusCode::FORBIDDEN,
        }
    })
}

fn unavailable(reason: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        format!("Devdy Browser unavailable: {reason}"),
    )
        .into_response()
}

async fn version(State(s): State<Arc<GwShared>>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&s, &headers) {
        return r.into_response();
    }
    let ep = match s.manager.ensure().await {
        Ok(ep) => ep,
        Err(e) => return unavailable(&e),
    };
    match super::manager::probe(ep.port).await {
        Ok(v) => axum::Json(rewrite_version(v, s.port)).into_response(),
        Err(e) => unavailable(&e),
    }
}

async fn ws_browser(
    State(s): State<Arc<GwShared>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let run_id = match authorize(&s, &headers) {
        Ok(r) => r,
        Err(r) => return r.into_response(),
    };
    let ep = match s.manager.ensure().await {
        Ok(ep) => ep,
        Err(e) => return unavailable(&e),
    };
    let cfg = s.live.clone();
    let upstream_url = format!("ws://127.0.0.1:{}{}", ep.port, ep.ws_path);
    ws.max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |sock| relay(s, sock, upstream_url, run_id, cfg))
}

enum Step {
    Actions(Vec<Action>),
    Skip,
    Close,
}

async fn relay(
    s: Arc<GwShared>,
    client: WebSocket,
    upstream_url: String,
    run_id: String,
    cfg: Arc<ScopeConfig>,
) {
    use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message as UpMsg};
    let up_cfg = WebSocketConfig {
        max_message_size: Some(MAX_MESSAGE),
        max_frame_size: Some(MAX_MESSAGE),
        ..Default::default()
    };
    let upstream = match tokio_tungstenite::connect_async_with_config(
        &upstream_url,
        Some(up_cfg),
        false,
    )
    .await
    {
        Ok((u, _)) => u,
        Err(_) => {
            tracing::warn!(event = "browser_gateway_upstream_failed", run_id = %run_id);
            return;
        }
    };
    let id = s
        .next_conn
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cancel = CancellationToken::new();
    lock(&s.conns).insert(
        id,
        Conn {
            run_id: run_id.clone(),
            cancel: cancel.clone(),
        },
    );
    if !still_authorized(&lock(&s.tokens), &run_id) {
        lock(&s.conns).remove(&id);
        tracing::debug!(event = "browser_gateway_revoked_on_open", run_id = %run_id);
        let (mut cl_tx, _) = client.split();
        let _ = cl_tx.close().await;
        return;
    }
    {
        let ownership = s.manager.shared.ownership.clone();
        lock(&ownership).connection_opened(&run_id);
    }
    s.manager.note_connection_change();
    tracing::debug!(event = "browser_gateway_open", run_id = %run_id);

    let ownership = s.manager.shared.ownership.clone();
    let (mut up_tx, mut up_rx) = upstream.split();
    let (mut cl_tx, mut cl_rx) = client.split();
    let mut scope = Scope::new(run_id.clone(), cfg);
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    'outer: loop {
        let step = tokio::select! {
            _ = cancel.cancelled() => Step::Close,
            m = cl_rx.next() => match m {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<Value>(&t) {
                    Ok(v) => Step::Actions(scope.on_client(v, &mut *lock(&ownership), Instant::now())),
                    Err(_) => Step::Close,
                },
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => Step::Skip,
                _ => Step::Close,
            },
            m = up_rx.next() => match m {
                Some(Ok(UpMsg::Text(t))) => match serde_json::from_str::<Value>(&t) {
                    Ok(v) => Step::Actions(scope.on_upstream(v, &mut *lock(&ownership), Instant::now())),
                    Err(_) => Step::Close,
                },
                Some(Ok(UpMsg::Ping(_))) | Some(Ok(UpMsg::Pong(_))) | Some(Ok(UpMsg::Frame(_))) => Step::Skip,
                _ => Step::Close,
            },
            _ = tick.tick() => Step::Actions(scope.on_tick(&mut *lock(&ownership), Instant::now())),
        };
        let actions = match step {
            Step::Actions(a) => a,
            Step::Skip => continue,
            Step::Close => break,
        };
        for a in actions {
            // Sends race revocation and a slow-client deadline, so a client
            // that stops reading can't hold the relay (and its tick) forever.
            let ok = match a {
                Action::ToClient(v) => tokio::select! {
                    r = tokio::time::timeout(SEND_TIMEOUT, cl_tx.send(Message::Text(v.to_string()))) => matches!(r, Ok(Ok(()))),
                    _ = cancel.cancelled() => false,
                },
                Action::ToUpstream(v) => tokio::select! {
                    r = tokio::time::timeout(SEND_TIMEOUT, up_tx.send(UpMsg::Text(v.to_string()))) => matches!(r, Ok(Ok(()))),
                    _ = cancel.cancelled() => false,
                },
                Action::CloseClient(reason) => {
                    tracing::debug!(event = "browser_gateway_close_client", reason = %reason);
                    break 'outer;
                }
            };
            if !ok {
                break 'outer;
            }
        }
    }
    let _ = cl_tx.close().await;
    let _ = up_tx.close().await;
    lock(&s.conns).remove(&id);
    lock(&ownership).connection_closed(&run_id, now_ms());
    s.manager.note_connection_change();
    s.manager.shared.emit_if_changed();
    tracing::debug!(event = "browser_gateway_closed", run_id = %run_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_deterministic_per_run_and_secret() {
        let a = derive_token(b"secret-1", "run-1");
        assert_eq!(a.len(), 22);
        assert_eq!(a, derive_token(b"secret-1", "run-1"));
        assert_ne!(a, derive_token(b"secret-1", "run-2"));
        assert_ne!(a, derive_token(b"secret-2", "run-1"));
        assert!(a
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        // HMAC-SHA256(key="key", "The quick brown fox jumps over the lazy dog")
        // = f7bc83f4…, base64url, first 22 chars.
        let v = derive_token(b"key", "The quick brown fox jumps over the lazy dog");
        assert_eq!(v, "97yD9DBThCSxMpjmqm-xQ-");
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
        assert!(!ct_eq("abc", "abcd"));
        assert!(ct_eq("", ""));
    }

    #[test]
    fn host_origin_and_token_checks() {
        let tokens = HashMap::from([("tok".to_string(), "run-1".to_string())]);
        let ok = check_request(Some("127.0.0.1:4000"), None, Some("tok"), 4000, &tokens);
        assert_eq!(ok, Ok("run-1".to_string()));
        assert_eq!(
            check_request(Some("127.0.0.1:4000"), Some(""), Some("tok"), 4000, &tokens),
            Ok("run-1".into())
        );
        assert_eq!(
            check_request(Some("localhost:4000"), None, Some("tok"), 4000, &tokens),
            Err(Denied::Host)
        );
        assert_eq!(
            check_request(Some("127.0.0.1:4001"), None, Some("tok"), 4000, &tokens),
            Err(Denied::Host)
        );
        assert_eq!(
            check_request(None, None, Some("tok"), 4000, &tokens),
            Err(Denied::Host)
        );
        assert_eq!(
            check_request(
                Some("127.0.0.1:4000"),
                Some("https://evil.example"),
                Some("tok"),
                4000,
                &tokens
            ),
            Err(Denied::Origin)
        );
        assert_eq!(
            check_request(Some("127.0.0.1:4000"), None, None, 4000, &tokens),
            Err(Denied::Token)
        );
        assert_eq!(
            check_request(Some("127.0.0.1:4000"), None, Some("bad"), 4000, &tokens),
            Err(Denied::Token)
        );
        // Revoked (removed) token.
        assert_eq!(
            check_request(
                Some("127.0.0.1:4000"),
                None,
                Some("tok"),
                4000,
                &HashMap::new()
            ),
            Err(Denied::Token)
        );
    }

    #[test]
    fn revocation_is_rechecked_after_registration() {
        let mut tokens = HashMap::from([("tok".to_string(), "run-1".to_string())]);
        assert!(still_authorized(&tokens, "run-1"));
        assert!(!still_authorized(&tokens, "run-2"));
        tokens.retain(|_, r| r != "run-1");
        assert!(!still_authorized(&tokens, "run-1"));
    }

    #[test]
    fn version_points_back_at_the_gateway() {
        let v = serde_json::json!({
            "Browser": "Chrome/131",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/browser/abc"
        });
        let r = rewrite_version(v, 5555);
        assert_eq!(
            r["webSocketDebuggerUrl"],
            "ws://127.0.0.1:5555/cdp/devtools/browser"
        );
        assert_eq!(r["Browser"], "Chrome/131");
    }
}
