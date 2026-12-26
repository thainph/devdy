//! A minimal `codex app-server` JSON-RPC client for account management (sign
//! in / out, account and rate-limit reads) on one Devdy-managed `CODEX_HOME`.
//!
//! The transport ([`RpcClient`]) is independent of the process so the flows can
//! be tested against an in-memory fake server. [`AppServer`] spawns the managed
//! codex (`engines::resolve`) with a clean auth environment and holds the
//! engine lease until the process is gone.
//!
//! Security: credentials only ever live in `<codex_home>/auth.json`, written by
//! codex itself. Nothing here logs request/response bodies; the browser auth URL
//! (it carries `state` / PKCE parameters) and the device user code are only
//! handed to the caller for the UI.

use crate::engines::{Engine, EngineLease};
use crate::runs::sidecar::{
    augment_command_path, detach_process_group, inherit_lease_fds, kill_process_group,
    prepend_extra_path, resolve_engine,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Mutex};

/// Every request is answered right away (login completion arrives later as a
/// notification), so a silent server is stuck.
pub const RPC_TIMEOUT: Duration = Duration::from_secs(20);

/// Env vars that would make codex authenticate with something other than the
/// account's own `auth.json`; cleared whenever a managed `CODEX_HOME` is set.
pub const CODEX_AUTH_OVERRIDE_ENV: &[&str] = &[
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "CODEX_AUTH",
    "CODEX_AGENT_IDENTITY_AUTH",
    "CODEX_HOME",
];

/// Point a spawned codex (or Codex sidecar) at a Devdy-managed account home.
/// `None` leaves the environment alone (legacy global `~/.codex`), mirroring
/// `apply_claude_config_dir`.
pub fn apply_codex_home(cmd: &mut tokio::process::Command, codex_home: Option<&Path>) {
    let Some(home) = codex_home.filter(|p| !p.as_os_str().is_empty()) else {
        return;
    };
    for key in CODEX_AUTH_OVERRIDE_ENV {
        cmd.env_remove(key);
    }
    cmd.env("CODEX_HOME", home);
}

#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: Option<i64>,
    pub message: String,
}

impl RpcError {
    fn local(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }

    /// Codex answers account RPCs that need a login with this wording
    /// (`-32600 "codex account authentication required…"`).
    pub fn is_auth_required(&self) -> bool {
        let m = self.message.to_ascii_lowercase();
        m.contains("authentication required") || m.contains("not logged in")
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(code) => write!(f, "{} ({code})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

type Pending = Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

/// Newline-delimited JSON-RPC 2.0 over any byte stream pair.
pub struct RpcClient {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    notifications: Mutex<mpsc::UnboundedReceiver<(String, Value)>>,
    next_id: AtomicU64,
}

impl RpcClient {
    pub fn new<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let (note_tx, note_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::default();

        tokio::spawn(async move {
            let mut writer = writer;
            while let Some(line) = out_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err()
                    || writer.write_all(b"\n").await.is_err()
                    || writer.flush().await.is_err()
                {
                    break;
                }
            }
        });

        let reader_pending = pending.clone();
        let reply = out_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let method = msg.get("method").and_then(Value::as_str);
                let id = msg.get("id").filter(|v| !v.is_null());
                match (method, id) {
                    (Some(method), None) => {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        let _ = note_tx.send((method.to_string(), params));
                    }
                    // A server→client request (approvals etc.): nothing in an
                    // account flow should ask, so refuse instead of hanging it.
                    (Some(_), Some(id)) => {
                        let _ = reply.send(
                            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "unsupported by devdy account client" } })
                                .to_string(),
                        );
                    }
                    (None, Some(id)) => {
                        let Some(id) = id.as_u64() else { continue };
                        let Some(tx) = reader_pending.lock().ok().and_then(|mut p| p.remove(&id))
                        else {
                            continue;
                        };
                        let result = match msg.get("error") {
                            Some(err) => Err(RpcError {
                                code: err.get("code").and_then(Value::as_i64),
                                message: err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("codex app-server error")
                                    .to_string(),
                            }),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(result);
                    }
                    (None, None) => {}
                }
            }
            // Stream closed: fail whatever is still waiting.
            if let Ok(mut p) = reader_pending.lock() {
                for (_, tx) in p.drain() {
                    let _ = tx.send(Err(RpcError::local("codex app-server exited")));
                }
            }
        });

        Self {
            out: out_tx,
            pending,
            notifications: Mutex::new(note_rx),
            next_id: AtomicU64::new(1),
        }
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| RpcError::local("rpc state poisoned"))?
            .insert(id, tx);
        let mut msg = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() {
            msg["params"] = params;
        }
        if self.out.send(msg.to_string()).is_err() {
            self.forget(id);
            return Err(RpcError::local("codex app-server is not running"));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(RpcError::local("codex app-server exited")),
            Err(_) => {
                self.forget(id);
                Err(RpcError::local(format!(
                    "no response from codex app-server to {method} after {}s",
                    timeout.as_secs()
                )))
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        let mut msg = json!({ "jsonrpc": "2.0", "method": method });
        if !params.is_null() {
            msg["params"] = params;
        }
        let _ = self.out.send(msg.to_string());
    }

    /// The next server notification; `None` once the server is gone.
    pub async fn next_notification(&self) -> Option<(String, Value)> {
        self.notifications.lock().await.recv().await
    }

    fn forget(&self, id: u64) {
        if let Ok(mut p) = self.pending.lock() {
            p.remove(&id);
        }
    }
}

// ── Account flows ───────────────────────────────────────────────────────────

/// `initialize` + `initialized`, as the Codex sidecar does.
pub async fn handshake(rpc: &RpcClient) -> Result<(), RpcError> {
    rpc.request(
        "initialize",
        json!({
            "clientInfo": { "name": "devdy-accounts", "title": "Devdy", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true, "requestAttestation": false },
        }),
        RPC_TIMEOUT,
    )
    .await?;
    rpc.notify("initialized", Value::Null);
    Ok(())
}

/// What `account/read` says about the home's login.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountInfo {
    pub logged_in: bool,
    /// `chatgpt` | `apiKey` | … (codex's account `type`).
    pub auth_mode: Option<String>,
    pub email: Option<String>,
    pub plan_type: Option<String>,
    pub workspace_name: Option<String>,
}

pub fn parse_account(result: &Value) -> AccountInfo {
    let Some(account) = result.get("account").filter(|a| a.is_object()) else {
        return AccountInfo::default();
    };
    let text = |k: &str| {
        account
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    AccountInfo {
        logged_in: true,
        auth_mode: text("type"),
        email: text("email"),
        plan_type: text("planType"),
        workspace_name: text("workspaceName"),
    }
}

pub async fn read_account(rpc: &RpcClient, refresh_token: bool) -> Result<AccountInfo, RpcError> {
    let result = rpc
        .request(
            "account/read",
            json!({ "refreshToken": refresh_token }),
            RPC_TIMEOUT,
        )
        .await?;
    Ok(parse_account(&result))
}

/// The raw `account/rateLimits/read` result (`{ rateLimits: {...}, ... }`).
pub async fn read_rate_limits(rpc: &RpcClient) -> Result<Value, RpcError> {
    rpc.request("account/rateLimits/read", Value::Null, RPC_TIMEOUT)
        .await
}

pub async fn logout(rpc: &RpcClient) -> Result<(), RpcError> {
    rpc.request("account/logout", Value::Null, RPC_TIMEOUT)
        .await
        .map(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginMethod {
    /// ChatGPT in the browser; codex listens on the fixed `127.0.0.1:1455`.
    Browser,
    /// ChatGPT device code (no local callback).
    Device,
}

impl LoginMethod {
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.map(str::trim).unwrap_or("browser") {
            "" | "browser" => Ok(Self::Browser),
            "device" => Ok(Self::Device),
            other => Err(format!("unknown login method '{other}'")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoginStart {
    Browser {
        login_id: String,
        auth_url: String,
    },
    Device {
        login_id: String,
        verification_url: String,
        user_code: String,
    },
}

impl LoginStart {
    pub fn login_id(&self) -> &str {
        match self {
            Self::Browser { login_id, .. } | Self::Device { login_id, .. } => login_id,
        }
    }
}

pub async fn start_login(rpc: &RpcClient, method: LoginMethod) -> Result<LoginStart, RpcError> {
    let kind = match method {
        LoginMethod::Browser => "chatgpt",
        LoginMethod::Device => "chatgptDeviceCode",
    };
    let r = rpc
        .request("account/login/start", json!({ "type": kind }), RPC_TIMEOUT)
        .await?;
    let s = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
    let login_id =
        s("loginId").ok_or_else(|| RpcError::local("login/start returned no loginId"))?;
    match method {
        LoginMethod::Browser => {
            let auth_url = s("authUrl")
                .filter(|u| u.starts_with("https://"))
                .ok_or_else(|| RpcError::local("login/start returned no auth URL"))?;
            Ok(LoginStart::Browser { login_id, auth_url })
        }
        LoginMethod::Device => {
            let verification_url = s("verificationUrl")
                .filter(|u| u.starts_with("https://"))
                .ok_or_else(|| RpcError::local("login/start returned no verification URL"))?;
            let user_code = s("userCode")
                .ok_or_else(|| RpcError::local("login/start returned no user code"))?;
            Ok(LoginStart::Device {
                login_id,
                verification_url,
                user_code,
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoginOutcome {
    Success,
    /// codex reported failure (its `error` text, if any).
    Failed(Option<String>),
    Cancelled,
    TimedOut,
    /// The app-server went away before reporting.
    Exited,
}

/// Wait for `account/login/completed` of `login_id`. On cancel (or timeout) the
/// login is cancelled server-side (`account/login/cancel`) so codex releases
/// the callback port before the process is killed.
pub async fn wait_login(
    rpc: &RpcClient,
    login_id: &str,
    timeout: Duration,
    cancel: &tokio::sync::Notify,
) -> LoginOutcome {
    let wait = async {
        loop {
            let Some((method, params)) = rpc.next_notification().await else {
                return LoginOutcome::Exited;
            };
            if method != "account/login/completed" {
                continue;
            }
            let id = params.get("loginId").and_then(Value::as_str);
            if id.is_some_and(|id| id != login_id) {
                continue;
            }
            return if params
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                LoginOutcome::Success
            } else {
                LoginOutcome::Failed(
                    params
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                )
            };
        }
    };
    let outcome = tokio::select! {
        res = tokio::time::timeout(timeout, wait) => res.unwrap_or(LoginOutcome::TimedOut),
        _ = cancel.notified() => LoginOutcome::Cancelled,
    };
    if matches!(outcome, LoginOutcome::Cancelled | LoginOutcome::TimedOut) {
        let _ = rpc
            .request(
                "account/login/cancel",
                json!({ "loginId": login_id }),
                Duration::from_secs(3),
            )
            .await;
    }
    outcome
}

// ── Process ─────────────────────────────────────────────────────────────────

/// A running `codex app-server` on one `CODEX_HOME`. Killed (whole process
/// group) on drop; the engine lease outlives the process.
pub struct AppServer {
    pub rpc: RpcClient,
    child: tokio::process::Child,
    _proc: Option<crate::procs::ProcGuard>,
    _lease: EngineLease,
}

impl AppServer {
    /// Spawn the managed codex and complete the handshake.
    pub async fn start(codex_home: &Path, label: &str) -> Result<Self, String> {
        let lease = resolve_engine(Engine::Codex)?;
        let server = Self::spawn_with(lease, codex_home, label)?;
        handshake(&server.rpc)
            .await
            .map_err(|e| format!("codex app-server did not start: {}", e.message))?;
        Ok(server)
    }

    fn spawn_with(lease: EngineLease, codex_home: &Path, label: &str) -> Result<Self, String> {
        let mut cmd = tokio::process::Command::new(&lease.bin);
        // File credential store, whatever the user's global config says, so the
        // login stays inside this home (never the shared Keychain item).
        cmd.arg("-c")
            .arg("cli_auth_credentials_store=\"file\"")
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Ok(home) = std::env::var("HOME") {
            cmd.current_dir(home);
        }
        augment_command_path(&mut cmd);
        prepend_extra_path(&mut cmd, &lease);
        apply_codex_home(&mut cmd, Some(codex_home));
        inherit_lease_fds(&mut cmd, &[&lease]);
        detach_process_group(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start codex app-server: {e}"))?;
        let proc = crate::procs::track(
            crate::procs::ProcSpec::new(crate::procs::ProcKind::Probe, label),
            child.id(),
        );
        let stdin = child
            .stdin
            .take()
            .ok_or("codex app-server stdin unavailable")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("codex app-server stdout unavailable")?;
        Ok(Self {
            rpc: RpcClient::new(stdout, stdin),
            child,
            _proc: proc,
            _lease: lease,
        })
    }
}

impl AppServer {
    /// Stop the server and wait (bounded) until the process has really exited,
    /// so its home can be signed out of / removed and its callback port is
    /// free again. Dropping only signals it.
    pub async fn shutdown(mut self) {
        if let Some(pid) = self.child.id() {
            kill_process_group(pid);
        }
        let _ = self.child.start_kill();
        if tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .is_err()
        {
            tracing::warn!("codex app-server did not exit in time");
        }
    }
}

impl Drop for AppServer {
    fn drop(&mut self) {
        if let Some(pid) = self.child.id() {
            kill_process_group(pid);
        }
        let _ = self.child.start_kill();
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! An in-memory app-server: answers each request through `handler`
    //! (`Ok(result)` / `Err((code, message))`) and lets the test push
    //! notifications.
    use super::*;
    use tokio::io::{duplex, DuplexStream};

    pub type Handler = Box<dyn Fn(&str, &Value) -> Result<Value, (i64, String)> + Send + Sync>;

    pub struct FakeServer {
        pub client: RpcClient,
        notes: mpsc::UnboundedSender<Value>,
        pub calls: Arc<StdMutex<Vec<(String, Value)>>>,
    }

    impl FakeServer {
        pub fn notify(&self, method: &str, params: Value) {
            let _ = self
                .notes
                .send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        }
        pub fn methods(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|(m, _)| m.clone())
                .collect()
        }
    }

    pub fn start(handler: Handler) -> FakeServer {
        let (client_io, server_io): (DuplexStream, DuplexStream) = duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (sr, mut sw) = tokio::io::split(server_io);
        let (note_tx, mut note_rx) = mpsc::unbounded_channel::<Value>();
        let calls: Arc<StdMutex<Vec<(String, Value)>>> = Arc::default();
        let log = calls.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(sr).lines();
            loop {
                let out = tokio::select! {
                    line = lines.next_line() => {
                        let Ok(Some(line)) = line else { break };
                        let msg: Value = serde_json::from_str(&line).unwrap();
                        let method = msg["method"].as_str().unwrap_or_default().to_string();
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        log.lock().unwrap().push((method.clone(), params.clone()));
                        let Some(id) = msg.get("id").cloned() else { continue };
                        if msg.get("method").is_none() { continue; }
                        match handler(&method, &params) {
                            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                            Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
                        }
                    }
                    note = note_rx.recv() => match note { Some(n) => n, None => break },
                };
                if sw.write_all(format!("{out}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        FakeServer {
            client: RpcClient::new(cr, cw),
            notes: note_tx,
            calls,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake;
    use super::*;

    fn standard(method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(json!({ "codexHome": "/tmp/x" })),
            "account/read" => Ok(json!({
                "account": { "type": "chatgpt", "email": "a@b.c", "planType": "plus", "workspaceName": null },
                "requiresOpenaiAuth": true
            })),
            "account/login/start" => match params["type"].as_str() {
                Some("chatgpt") => Ok(
                    json!({ "type": "chatgpt", "loginId": "L1", "authUrl": "https://auth.openai.com/oauth/authorize?state=s" }),
                ),
                Some("chatgptDeviceCode") => Ok(
                    json!({ "type": "chatgptDeviceCode", "loginId": "L2", "verificationUrl": "https://auth.openai.com/codex/device", "userCode": "ABCD-EFGH" }),
                ),
                _ => Err((-32602, "bad type".into())),
            },
            "account/login/cancel" => Ok(json!({ "status": "canceled" })),
            "account/logout" => Ok(json!({})),
            "account/rateLimits/read" => Err((
                -32600,
                "codex account authentication required to read rate limits".into(),
            )),
            _ => Err((-32601, "method not found".into())),
        }
    }

    #[tokio::test]
    async fn handshake_and_account_read() {
        let s = fake::start(Box::new(standard));
        handshake(&s.client).await.unwrap();
        let info = read_account(&s.client, true).await.unwrap();
        assert_eq!(
            info,
            AccountInfo {
                logged_in: true,
                auth_mode: Some("chatgpt".into()),
                email: Some("a@b.c".into()),
                plan_type: Some("plus".into()),
                workspace_name: None,
            }
        );
        let calls = s.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, "initialize");
        assert_eq!(calls[1].0, "initialized");
        assert_eq!(
            calls[2],
            ("account/read".into(), json!({ "refreshToken": true }))
        );
    }

    #[test]
    fn logged_out_account() {
        let info = parse_account(&json!({ "account": null, "requiresOpenaiAuth": true }));
        assert!(!info.logged_in);
        assert_eq!(info, AccountInfo::default());
    }

    #[tokio::test]
    async fn auth_required_errors_are_recognised() {
        let s = fake::start(Box::new(standard));
        let err = read_rate_limits(&s.client).await.unwrap_err();
        assert_eq!(err.code, Some(-32600));
        assert!(err.is_auth_required());
    }

    #[tokio::test]
    async fn browser_login_completes() {
        let s = fake::start(Box::new(standard));
        let start = start_login(&s.client, LoginMethod::Browser).await.unwrap();
        assert!(
            matches!(&start, LoginStart::Browser { login_id, auth_url } if login_id == "L1" && auth_url.starts_with("https://"))
        );
        // Unrelated notifications and other logins are skipped.
        s.notify("account/rateLimits/updated", json!({}));
        s.notify(
            "account/login/completed",
            json!({ "loginId": "OTHER", "success": false }),
        );
        s.notify(
            "account/login/completed",
            json!({ "loginId": "L1", "success": true }),
        );
        let cancel = tokio::sync::Notify::new();
        let out = wait_login(&s.client, "L1", Duration::from_secs(5), &cancel).await;
        assert_eq!(out, LoginOutcome::Success);
        assert!(!s.methods().contains(&"account/login/cancel".to_string()));
    }

    #[tokio::test]
    async fn device_login_reports_failure() {
        let s = fake::start(Box::new(standard));
        let start = start_login(&s.client, LoginMethod::Device).await.unwrap();
        assert_eq!(
            start,
            LoginStart::Device {
                login_id: "L2".into(),
                verification_url: "https://auth.openai.com/codex/device".into(),
                user_code: "ABCD-EFGH".into()
            }
        );
        s.notify(
            "account/login/completed",
            json!({ "loginId": "L2", "success": false, "error": "expired" }),
        );
        let cancel = tokio::sync::Notify::new();
        let out = wait_login(&s.client, "L2", Duration::from_secs(5), &cancel).await;
        assert_eq!(out, LoginOutcome::Failed(Some("expired".into())));
    }

    #[tokio::test]
    async fn cancel_sends_login_cancel() {
        let s = fake::start(Box::new(standard));
        let cancel = Arc::new(tokio::sync::Notify::new());
        let c = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            c.notify_one();
        });
        let out = wait_login(&s.client, "L1", Duration::from_secs(5), &cancel).await;
        assert_eq!(out, LoginOutcome::Cancelled);
        let calls = s.calls.lock().unwrap().clone();
        assert!(calls.contains(&("account/login/cancel".into(), json!({ "loginId": "L1" }))));
    }

    #[tokio::test]
    async fn timeout_cancels_too() {
        let s = fake::start(Box::new(standard));
        let cancel = tokio::sync::Notify::new();
        let out = wait_login(&s.client, "L1", Duration::from_millis(50), &cancel).await;
        assert_eq!(out, LoginOutcome::TimedOut);
        assert!(s.methods().contains(&"account/login/cancel".to_string()));
    }

    #[tokio::test]
    async fn closed_stream_fails_pending_and_ends_notifications() {
        let (client_io, server_io) = tokio::io::duplex(1024);
        let (r, w) = tokio::io::split(client_io);
        let rpc = RpcClient::new(r, w);
        let req = rpc.request("account/read", Value::Null, Duration::from_secs(5));
        let close = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            drop(server_io);
        };
        let (res, _) = tokio::join!(req, close);
        assert!(res.unwrap_err().message.contains("exited"));
        assert!(rpc.next_notification().await.is_none());
        let cancel = tokio::sync::Notify::new();
        assert_eq!(
            wait_login(&rpc, "L", Duration::from_secs(1), &cancel).await,
            LoginOutcome::Exited
        );
    }

    #[tokio::test]
    async fn server_requests_are_refused() {
        let (client_io, server_io) = tokio::io::duplex(4096);
        let (r, w) = tokio::io::split(client_io);
        let _rpc = RpcClient::new(r, w);
        let (sr, mut sw) = tokio::io::split(server_io);
        sw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"item/tool/requestUserInput\",\"params\":{}}\n")
            .await
            .unwrap();
        let mut lines = BufReader::new(sr).lines();
        let line = lines.next_line().await.unwrap().unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["error"]["code"], -32601);
    }

    #[test]
    fn login_method_parse() {
        assert_eq!(LoginMethod::parse(None).unwrap(), LoginMethod::Browser);
        assert_eq!(
            LoginMethod::parse(Some("device")).unwrap(),
            LoginMethod::Device
        );
        assert!(LoginMethod::parse(Some("apiKey")).is_err());
    }

    #[test]
    fn codex_home_env_is_isolated() {
        let mut cmd = tokio::process::Command::new("true");
        cmd.env("OPENAI_API_KEY", "x")
            .env("CODEX_HOME", "/elsewhere");
        apply_codex_home(&mut cmd, Some(Path::new("/acct")));
        let envs: HashMap<_, _> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(envs.get("CODEX_HOME"), Some(&Some("/acct".to_string())));
        assert_eq!(envs.get("OPENAI_API_KEY"), Some(&None));
        assert_eq!(envs.get("CODEX_API_KEY"), Some(&None));

        let mut legacy = tokio::process::Command::new("true");
        apply_codex_home(&mut legacy, None);
        assert_eq!(legacy.as_std().get_envs().count(), 0);
    }
}
