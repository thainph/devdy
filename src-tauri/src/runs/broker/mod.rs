//! Credential broker (GĐ2).
//!
//! Tools served: `gh`/`glab`/`git` (tokens), `aws` (minted creds), `az` (the
//! linked Azure account's config dir), `terraform` (AWS and/or Azure), plus
//! data requests from the built-in MCP server (`radar`, `slack_*`,
//! `github_prs` / `github_mentions`, skill / rule `groups`).
//!
//! A per-run Unix-socket server that receives `{project_id,tool,argv,host}`
//! NDJSON requests from the (future GĐ3) `gh`/`glab`/git shim, applies the pure
//! policy engine (`policy`), consults an injectable `Approver` on `Ask`, resolves
//! the project's token fail-closed (`token`), and replies with
//! `{decision,reason?,token?}`. Every request is audited without the token.
//!
//! GĐ2 scope: this module stands alone and is unit-tested. It is NOT wired into
//! `runs.rs` — the run spawn path is unchanged (Hard Rule 8). GĐ3 will call
//! `start_broker` and pass a modal-backed `Approver`.

pub mod approver;
pub mod audit;
pub mod aws_multi;
pub mod github_inbox;
pub mod groups;
pub mod mcp_creds;
pub mod policy;
pub mod radar;
pub mod slack;
pub mod token;

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::db::Db;
use approver::Approver;
use async_trait::async_trait;
use policy::PolicyDecision;
use tauri::AppHandle;

/// Request sent by the shim over the socket (one NDJSON line).
#[derive(Debug, Deserialize)]
pub struct BrokerRequest {
    pub project_id: String,
    pub tool: String,
    pub argv: Vec<String>,
    #[serde(default)]
    pub host: Option<String>,
    /// GĐ7: the run that issued this request. The app-wide singleton broker uses
    /// it to route an `Ask` to the right run's permission modal. Optional for
    /// backward-compat: absent → no live run to approve against, so any `Ask`
    /// fail-closed denies (reads/allows are unaffected).
    #[serde(default)]
    pub run_id: Option<String>,
    /// gh / glab / git: the account the command picked (`DEVDY_GIT_ACCOUNT`) —
    /// label, username or id of one of the project's enabled accounts. Absent →
    /// the default account.
    #[serde(default)]
    pub account: Option<String>,
    /// git credential helper only: the username of the remote URL
    /// (`https://<user>@host/...`). Selects that account when it is enabled.
    #[serde(default)]
    pub username: Option<String>,
    /// aws / terraform: the AWS account the command picked (`DEVDY_AWS_ACCOUNT`)
    /// — label, account id, profile name or id of an enabled account. Absent →
    /// the default account.
    #[serde(default)]
    pub aws_account: Option<String>,
    /// aws only: the `--profile` value the shim stripped from the command. Picks
    /// that enabled account; with several enabled, an unknown one is denied.
    #[serde(default)]
    pub aws_profile: Option<String>,
    /// az / terraform: the Azure account the command picked
    /// (`DEVDY_AZURE_ACCOUNT`) — label, subscription or id of an enabled account.
    /// Absent → the default account.
    #[serde(default)]
    pub azure_account: Option<String>,
    /// wrangler: the Cloudflare account the command picked
    /// (`DEVDY_CLOUDFLARE_ACCOUNT`) — label, Cloudflare account name / id or id
    /// of an enabled account. Absent → the default account.
    #[serde(default)]
    pub cloudflare_account: Option<String>,
    /// wrangler: the `account_id` the shim read from the selected wrangler
    /// config (top level or `env.<name>`). Differs from the linked account's →
    /// an Allow becomes an Ask with a warning (the config wins over
    /// CLOUDFLARE_ACCOUNT_ID in wrangler).
    #[serde(default)]
    pub cf_config_account_id: Option<String>,
    /// wrangler: the shim could not read / parse a project `.env*` file it must
    /// filter → deny `cloudflare_env_file_unreadable`.
    #[serde(default)]
    pub cf_env_file_error: Option<bool>,
    /// terraform only: the shim found code in the config that runs outside
    /// Terraform (`data "external"`, `local-exec`, `data "http"`), or could not
    /// read the config (fail-closed). Absent → false (other shims never send it).
    #[serde(default)]
    pub tf_external_code: bool,
    /// Up to a few `file:kind` labels backing `tf_external_code`, for the reason.
    #[serde(default)]
    pub tf_external_hits: Vec<String>,
    /// gh / glab only: AI signatures the shim found in the text the call would
    /// post (one short label each, incl. "cannot read …" when it could not check
    /// a body file). Non-empty → deny. Absent → none (older shim).
    #[serde(default)]
    pub ai_trace_hits: Vec<String>,
    /// mcp only: the MCP server whose env/headers are wanted — a user server's
    /// id, or `@conductor` (see `mcp_creds`).
    #[serde(default)]
    pub server: Option<String>,
    /// google only: mint a fresh access token instead of reusing the cached one
    /// (the server got a 401).
    #[serde(default)]
    pub refresh: bool,
    /// slack_reply only: the reply to post (not a secret; kept out of the audit).
    #[serde(default)]
    pub text: Option<String>,
    /// groups only: the operation's arguments (names, ids; not secret; kept out
    /// of the audit).
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
    /// terraform: the shim saw `DEVDY_AWS_ACCOUNTS` or `.tf` profile literals
    /// and can run several AWS accounts (see `aws_multi`). Absent → old format.
    #[serde(default)]
    pub aws_multi: bool,
    /// terraform: the selectors of `DEVDY_AWS_ACCOUNTS`, in order (`[0]` = the
    /// default account).
    #[serde(default)]
    pub aws_accounts: Vec<String>,
    /// terraform: the `profile=selector` entries of `DEVDY_AWS_ACCOUNTS`.
    #[serde(default)]
    pub aws_profile_aliases: Vec<aws_multi::AwsProfileAlias>,
    /// terraform: literal `profile = "…"` values from the `.tf` files and
    /// `-backend-config` (at most `aws_multi::MAX_TF_PROFILES` are used).
    #[serde(default)]
    pub aws_tf_profiles: Vec<String>,
    /// aws_cred: the grant of the terraform command (secret-ish; never logged).
    #[serde(default)]
    pub aws_grant: Option<String>,
    /// aws_cred: which account of the grant.
    #[serde(default)]
    pub aws_account_index: Option<usize>,
    /// terraform: the shim found `shared_*_file(s)` in the `.tf` files or a
    /// local-config / static-credential key in a `-backend-config`.
    #[serde(default)]
    pub tf_aws_local_config: bool,
    /// Up to a few short labels backing `tf_aws_local_config` (no values).
    #[serde(default)]
    pub tf_aws_local_config_hits: Vec<String>,
}

/// Response returned to the shim (one NDJSON line). Secret fields are only
/// present when the decision is `allow` and credentials were resolved.
#[derive(Serialize, Default)]
pub struct BrokerResponse {
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// GitHub/GitLab token for gh/glab/git. Secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// gh/glab: host of the account the token belongs to (not a secret). The glab
    /// shim points glab at it (GITLAB_HOST) so the token only goes to that host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Credential username for the git credential helper (NOT a secret). Only set
    /// on the `git credential get` branch; `None` (and thus omitted from JSON) for
    /// gh/glab so the existing shim contract is unchanged (backward-compat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// AWS credential fields for the aws/terraform shims / credential_process
    /// helper. `aws_secret_access_key` and `aws_session_token` are secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_access_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_secret_access_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_session_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_region: Option<String>,
    /// Label of the AWS account the creds belong to (not a secret), so the aws
    /// shim can tell the agent which account a `--profile` resolved to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_account_label: Option<String>,
    /// aws_cred: expiry of the creds (RFC 3339), for `credential_process`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_expiration: Option<String>,
    /// terraform with several AWS accounts: grant + account/profile layout. No
    /// secret (creds only travel through `aws_cred`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_multi: Option<aws_multi::AwsMultiResp>,
    /// terraform single-account path: `.tf` profile literals that matched no
    /// enabled account (the shim prints a hint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_unmatched_profiles: Option<Vec<String>>,
    /// Azure fields for the az/terraform shims: the linked account's isolated
    /// AZURE_CONFIG_DIR plus tenant/subscription ids. The path itself is not a
    /// credential, but the dir holds a plaintext MSAL token cache (refresh
    /// tokens) readable by the same OS user — the same limitation as AWS profile
    /// mode's ~/.aws SSO cache. Never log the dir's contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azure_config_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azure_tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azure_subscription_id: Option<String>,
    /// wrangler: short-lived Cloudflare OAuth access token (only when the
    /// command needs a credential). Secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_api_token: Option<String>,
    /// wrangler: the Cloudflare account id the token is meant for (not secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_account_id: Option<String>,
    /// wrangler: absolute paths of the managed node / wrangler entry / dotenv
    /// helpers, and the empty config dir for XDG_CONFIG_HOME. Always present on
    /// a wrangler allow (the shim denies when any is missing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrangler_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrangler_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dotenv_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dotenv_expand_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_empty_dir: Option<String>,
    /// mcp: env a user stdio server is started with. Secret values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<std::collections::HashMap<String, String>>,
    /// mcp: headers for an HTTP/SSE server (incl. the conductor's bearer). Secret values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<std::collections::HashMap<String, String>>,
    /// radar: projects whose refresh failed → the error (not secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<std::collections::HashMap<String, String>>,
    /// slack_*: the thread the request acted on (id, fetch_status, …; not secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack: Option<serde_json::Value>,
    /// github_prs / github_mentions: the cached list; groups: the result (not secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl BrokerResponse {
    fn deny(reason: impl Into<String>) -> Self {
        BrokerResponse {
            decision: "deny".into(),
            reason: Some(reason.into()),
            ..Default::default()
        }
    }
    fn allow_token(token: String, host: String) -> Self {
        BrokerResponse {
            decision: "allow".into(),
            token: Some(token),
            host: Some(host),
            ..Default::default()
        }
    }
    fn allow_mcp(
        env: std::collections::HashMap<String, String>,
        headers: std::collections::HashMap<String, String>,
    ) -> Self {
        BrokerResponse {
            decision: "allow".into(),
            env: Some(env),
            headers: Some(headers),
            ..Default::default()
        }
    }
    fn allow_credential(token: String, username: String) -> Self {
        BrokerResponse {
            decision: "allow".into(),
            token: Some(token),
            username: Some(username),
            ..Default::default()
        }
    }
    fn allow_aws(creds: token::ResolvedAwsCredentials) -> Self {
        Self::allow_cloud(Some(creds), None)
    }
    fn allow_azure(azure: token::ResolvedAzureAccount) -> Self {
        Self::allow_cloud(None, Some(azure))
    }
    /// wrangler allow: the managed binary paths, plus the access token and the
    /// Cloudflare account id when the command needs a credential. Separate from
    /// [`Self::allow_cloud`]: terraform gets no Cloudflare credential in v1.
    fn allow_cloudflare(paths: &WranglerPaths, cred: Option<token::ResolvedCloudflare>) -> Self {
        let s = |p: &std::path::Path| Some(p.to_string_lossy().into_owned());
        let mut resp = BrokerResponse {
            decision: "allow".into(),
            wrangler_node: s(&paths.wrangler.node_path),
            wrangler_entry: s(&paths.wrangler.entry_js),
            dotenv_entry: s(&paths.wrangler.dotenv_entry),
            dotenv_expand_entry: s(&paths.wrangler.dotenv_expand_entry),
            cloudflare_empty_dir: s(&paths.empty_dir),
            ..Default::default()
        };
        if let Some(c) = cred {
            resp.cloudflare_api_token = Some(c.api_token);
            resp.cloudflare_account_id = Some(c.cf_account_id);
        }
        resp
    }
    /// wrangler allow for a command that needs no credential: the shim keeps
    /// the sentinel token.
    fn allow_cloudflare_no_token(paths: &WranglerPaths) -> Self {
        Self::allow_cloudflare(paths, None)
    }
    /// Allow carrying whichever cloud credentials resolved (terraform may need
    /// AWS, Azure, or both).
    fn allow_cloud(
        aws: Option<token::ResolvedAwsCredentials>,
        azure: Option<token::ResolvedAzureAccount>,
    ) -> Self {
        let mut resp = BrokerResponse {
            decision: "allow".into(),
            ..Default::default()
        };
        if let Some(creds) = aws {
            resp.aws_access_key_id = creds.access_key_id;
            resp.aws_secret_access_key = creds.secret_access_key;
            resp.aws_session_token = creds.session_token;
            resp.aws_profile = creds.profile_name;
            resp.aws_region = Some(creds.region);
            resp.aws_account_label = Some(creds.account_label);
        }
        if let Some(az) = azure {
            resp.azure_config_dir = Some(az.config_dir);
            resp.azure_tenant_id = az.tenant_id;
            resp.azure_subscription_id = az.subscription_id;
        }
        resp
    }
}

/// Resolves the right `Approver` for a request at serve time. The singleton
/// broker serves many runs from one socket, so it cannot hold a single
/// run-bound approver; instead it asks this resolver, per request, for the
/// approver of `run_id`. Returning `None` means "no live run to approve
/// against" → the caller fail-closed denies any `Ask`.
#[async_trait]
pub trait ApproverResolver: Send + Sync {
    async fn resolve(&self, run_id: Option<&str>) -> Option<Arc<dyn Approver>>;

    /// The project of live run `run_id` as registered when the run started —
    /// not as claimed by the request. `None` (unknown / ended run) → deny.
    fn run_project(&self, _run_id: &str) -> Option<String> {
        None
    }

    /// For an MCP credential request only: the project of `run_id` and whether
    /// the run is MCP-only (a prewarmed process before its first turn, see
    /// [`BrokerRunCtx::mcp_only`](crate::runs::BrokerRunCtx)). Unlike
    /// [`run_project`](Self::run_project), an MCP-only run is found here.
    fn mcp_run(&self, run_id: &str) -> Option<(String, bool)> {
        self.run_project(run_id).map(|p| (p, false))
    }

    /// Whether `run_id` is registered MCP-only: anything but an MCP credential
    /// request from it is denied outright.
    fn mcp_only(&self, run_id: &str) -> bool {
        self.mcp_run(run_id).is_some_and(|(_, only)| only)
    }
}

/// Deny reason for a non-MCP request from an MCP-only (prewarmed) run.
pub const MCP_ONLY_DENY: &str =
    "prewarmed run: only MCP server credentials are served until its first turn";

/// Config for the app-wide singleton broker.
pub struct BrokerConfig {
    /// Label used for the socket file name (`<label>.sock`). One stable label
    /// ("app") gives one long-lived socket shared by every run.
    pub socket_label: String,
    /// Per-request approver resolver (see `ApproverResolver`).
    pub resolver: Arc<dyn ApproverResolver>,
    /// App handle for user-facing side effects (e.g. an OS notification when an
    /// AWS SSO session expires mid-run). `None` in unit tests — notifications are
    /// then skipped, everything else is unchanged.
    pub app: Option<AppHandle>,
}

/// Handle to a running broker. Dropping it aborts the accept loop and removes the
/// socket file (best-effort — never panics if the file is already gone).
pub struct BrokerHandle {
    pub path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl BrokerHandle {
    /// Explicit stop: abort the loop and remove the socket file.
    #[allow(dead_code)] // used once the broker is wired into the run path (GĐ3)
    pub fn stop(self) {
        // Dropping runs the same cleanup.
        drop(self);
    }
}

impl Drop for BrokerHandle {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Try to create the broker socket directory, remove any stale socket, bind a
/// new one, and restrict it to the owner (0600). Returns the path and listener
/// on success.
fn try_bind_socket(dir: &PathBuf, label: &str) -> Result<(PathBuf, UnixListener), String> {
    let path = dir.join(format!("{label}.sock"));
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&path) {
            let mut perm = meta.permissions();
            perm.set_mode(0o600);
            let _ = std::fs::set_permissions(&path, perm);
        }
    }
    Ok((path, listener))
}

/// Bind the app-wide Unix socket, spawn the accept loop, and return a handle.
/// The socket path is `BrokerHandle.path`; pass it to every run's shim via env.
/// Lives for the whole app lifetime (dropped only on app exit), so runs never
/// race a per-run socket that appears/disappears with them.
///
/// Tries `/tmp/devdy-broker/` first; falls back to `~/.devdy/broker/` when
/// that directory is inaccessible (e.g. wrong owner from a previous root run).
pub async fn start_broker(db: Db, cfg: BrokerConfig) -> Result<BrokerHandle, String> {
    let primary = std::env::temp_dir().join("devdy-broker");
    let (path, listener) = match try_bind_socket(&primary, &cfg.socket_label) {
        Ok(v) => v,
        Err(primary_err) => {
            let home = std::env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| std::env::temp_dir());
            let fallback = home.join(".devdy").join("broker");
            tracing::warn!(
                event = "broker_primary_bind_failed",
                primary_dir = %primary.display(),
                fallback_dir = %fallback.display(),
                error = %primary_err,
            );
            try_bind_socket(&fallback, &cfg.socket_label).map_err(|e2| {
                format!("broker bind failed — primary: {primary_err}; fallback: {e2}")
            })?
        }
    };

    let resolver = cfg.resolver.clone();
    let db_clone = db.clone();
    let app = cfg.app.clone();

    let task = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _addr)) => {
                    let db = db_clone.clone();
                    let resolver = resolver.clone();
                    let app = app.clone();
                    // One task per connection; a bad client must not kill the loop.
                    tokio::spawn(async move {
                        if let Err(e) = handle_connection(stream, &db, resolver, app).await {
                            tracing::warn!(target: "devdy::broker", "connection error: {e}");
                        }
                    });
                }
                Err(e) => {
                    // Transient accept error; log and continue — never panic.
                    tracing::warn!(target: "devdy::broker", "accept error: {e}");
                }
            }
        }
    });

    Ok(BrokerHandle { path, task })
}

/// Read NDJSON requests from one connection and reply to each. Loops until EOF.
async fn handle_connection(
    stream: UnixStream,
    db: &Db,
    resolver: Arc<dyn ApproverResolver>,
    app: Option<AppHandle>,
) -> Result<(), String> {
    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();
    // Grants created on this connection; revoked when it is dropped, i.e. on
    // every way out of this function (EOF, error, peer gone mid-request).
    let mut conn = aws_multi::ConnState::new();
    // Lines that arrived while a previous request was still being processed.
    let mut queued: std::collections::VecDeque<String> = std::collections::VecDeque::new();

    loop {
        let line = match queued.pop_front() {
            Some(l) => l,
            None => match lines.next_line().await.map_err(|e| e.to_string())? {
                Some(l) => l,
                None => break,
            },
        };
        if line.trim().is_empty() {
            continue;
        }
        // Keep watching the peer while the request is processed: an `Ask` can
        // wait a long time on the user, and if the shim goes away meanwhile (its
        // Bash call timed out, the command was killed) nobody can use the answer.
        // Dropping the processing future then withdraws its prompt (see
        // `approver::PendingPromptGuard`). `next_line` is cancel-safe.
        let processing = process_line(&line, db, resolver.as_ref(), app.as_ref(), &mut conn);
        tokio::pin!(processing);
        let resp = loop {
            tokio::select! {
                resp = &mut processing => break Some(resp),
                next = lines.next_line() => match next {
                    Ok(Some(l)) => queued.push_back(l),
                    // EOF or read error: the requester is gone.
                    _ => break None,
                },
            }
        };
        let Some(resp) = resp else {
            return Ok(());
        };
        let mut out = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
        out.push('\n');
        write_half
            .write_all(out.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        write_half.flush().await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Process a single request line into a response, auditing along the way.
/// Never returns a token in any log or error path.
async fn process_line(
    line: &str,
    db: &Db,
    resolver: &dyn ApproverResolver,
    app: Option<&AppHandle>,
    conn: &mut aws_multi::ConnState,
) -> BrokerResponse {
    // 1. Parse — malformed → deny (fail-closed).
    let req: BrokerRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(_) => {
            audit::audit_request("?", "?", &[], "deny", Some("malformed request"));
            return BrokerResponse::deny("malformed request");
        }
    };

    // MCP credentials (Google access tokens, MCP server env/headers) are not
    // command invocations; they have their own fail-closed path.
    if mcp_creds::handles(&req.tool) {
        return mcp_creds::process(&req, db, resolver, app).await;
    }
    // A prewarmed process before its first turn gets MCP credentials only:
    // every other tool (gh, git, aws, az, terraform, wrangler, the built-in
    // server's data tools…) is denied, as for a run that is not live.
    if let Some(r) = req.run_id.as_deref().filter(|r| resolver.mcp_only(r)) {
        audit::audit_request(r, &req.tool, &req.argv, "deny", Some(MCP_ONLY_DENY));
        return BrokerResponse::deny(MCP_ONLY_DENY);
    }
    // Delivery Radar refreshes for the built-in MCP server: data, not credentials.
    if req.tool == radar::TOOL {
        return radar::process(&req, db, resolver).await;
    }
    // Slack threads for the built-in MCP server: add / refresh / reply (asks).
    if slack::handles(&req.tool) {
        return slack::process(&req, db, resolver, app).await;
    }
    // PR Inbox / GitHub Mentions lists for the built-in MCP server (read-only).
    if github_inbox::handles(&req.tool) {
        return github_inbox::process(&req, db, resolver, app).await;
    }
    // Skill / rule groups for the built-in MCP server (CRUD + members).
    if req.tool == groups::TOOL {
        return groups::process(&req, db, resolver).await;
    }
    // terraform multi-account `credential_process` helper: grant → creds.
    if req.tool == aws_multi::CRED_TOOL {
        return aws_multi::process_cred(&req, db, resolver, app).await;
    }

    // Audit under the run that issued the request (falls back to "?").
    let run_id = req.run_id.as_deref().unwrap_or("?");

    // 2. Pure policy.
    let decision = policy::evaluate_policy(&req.tool, &req.argv);
    let decision = match req.tool.as_str() {
        "az" => az_subscription_guard(db, &req, decision).await,
        "terraform" => policy::escalate_terraform_aws_local_config(
            policy::escalate_terraform_external_code(
                decision,
                &req.argv,
                req.tf_external_code,
                &req.tf_external_hits,
            ),
            &req.argv,
            req.tf_aws_local_config,
            &req.tf_aws_local_config_hits,
        ),
        "gh" | "glab" => policy::deny_ai_traces(decision, &req.ai_trace_hits),
        _ => decision,
    };

    // wrangler: the credential need is computed ONCE from the argv, before any
    // approval, and never changes afterwards (plan §4.7 "policy → resolve").
    let cred_need = (req.tool == "wrangler").then(|| policy::wrangler_credential_need(&req.argv));
    let (decision, wrangler_paths, cf_meta) = match cred_need {
        Some(need) => match wrangler_preflight(db, app, &req, run_id, decision, need).await {
            Ok(v) => v,
            Err(resp) => return *resp,
        },
        None => (decision, None, None),
    };

    // gh / glab / git: settle which account the call uses before asking the
    // user — an unknown DEVDY_GIT_ACCOUNT is denied up front, and an approval
    // prompt names the account (it matters when several are enabled).
    let sel = token::AccountSelect {
        run_id: req.run_id.as_deref(),
        account: req.account.as_deref(),
        url_username: req.username.as_deref(),
    };
    let decision = if is_git_tool(&req.tool) && !matches!(decision, PolicyDecision::Deny { .. }) {
        match token::pick_git_account(db, &req.project_id, &req.tool, req.host.as_deref(), sel)
            .await
        {
            Err(e) if e.starts_with(token::UNKNOWN_GIT_ACCOUNT) => {
                // Lists enabled account labels/usernames only — no secret.
                audit::audit_request(
                    run_id,
                    &req.tool,
                    &req.argv,
                    "deny",
                    Some(token::UNKNOWN_GIT_ACCOUNT),
                );
                return BrokerResponse::deny(e);
            }
            Ok(Some(acct)) => match decision {
                PolicyDecision::Ask { reason } => PolicyDecision::Ask {
                    reason: format!(
                        "{reason} (as {} account {})",
                        provider_name(acct.provider),
                        acct.display()
                    ),
                },
                d => d,
            },
            // No account / DB error: the resolve step below denies.
            _ => decision,
        }
    } else {
        decision
    };

    // aws / az / terraform: likewise settle the cloud account(s) up front.
    let sels = match cloud_selectors(db, &req, cred_need).await {
        Ok(v) => v,
        Err(e) => {
            audit::audit_request(
                run_id,
                &req.tool,
                &req.argv,
                "deny",
                Some(token::UNKNOWN_CLOUD_ACCOUNT),
            );
            return BrokerResponse::deny(e);
        }
    };
    // terraform with several AWS accounts: resolve the whole set before any
    // prompt (an unknown / conflicting entry is denied without asking), and
    // only for a run that is alive right now, in its own project.
    let aws_multi = if req.tool == "terraform" && !matches!(decision, PolicyDecision::Deny { .. }) {
        match aws_multi::plan_aws_multi(db, &req).await {
            Ok(v) => v,
            Err(e) => {
                let code = e.split(':').next().unwrap_or("aws_multi").to_string();
                audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(&code));
                return BrokerResponse::deny(e);
            }
        }
    } else {
        None
    };
    let multi_plan = match &aws_multi {
        Some(aws_multi::MultiOutcome::Multi(p)) => Some(p),
        _ => None,
    };
    if multi_plan.is_some() {
        let live = req.run_id.as_deref().and_then(|r| resolver.run_project(r));
        if live.as_deref() != Some(req.project_id.as_str()) {
            let reason = format!(
                "{}: no live run of this project for this terraform command",
                aws_multi::AWS_MULTI_SESSION
            );
            audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(&reason));
            return BrokerResponse::deny(reason);
        }
    }
    let decision = if is_cloud_tool(&req.tool) && !matches!(decision, PolicyDecision::Deny { .. }) {
        match cloud_ask_suffix(db, &req, &sels, multi_plan).await {
            Err(e) if e.starts_with(token::UNKNOWN_CLOUD_ACCOUNT) => {
                // Lists enabled account labels/ids only — no secret.
                audit::audit_request(
                    run_id,
                    &req.tool,
                    &req.argv,
                    "deny",
                    Some(token::UNKNOWN_CLOUD_ACCOUNT),
                );
                return BrokerResponse::deny(e);
            }
            Ok(Some(suffix)) => match decision {
                PolicyDecision::Ask { reason } => PolicyDecision::Ask {
                    reason: format!("{reason} ({suffix})"),
                },
                d => d,
            },
            // No account / DB error: the resolve step below denies.
            _ => decision,
        }
    } else {
        decision
    };

    // 3. Resolve decision → whether we proceed to token resolution.
    let (proceed, base_resp): (bool, Option<BrokerResponse>) = match &decision {
        PolicyDecision::Deny { reason } => {
            audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
            (false, Some(BrokerResponse::deny(reason.clone())))
        }
        PolicyDecision::Ask { reason } => {
            // Route the Ask to the issuing run's approver. No live run (ended, or
            // no run_id) → fail-closed deny; we never auto-approve a write.
            let approved = match resolver.resolve(req.run_id.as_deref()).await {
                Some(approver) => approver.approve(&req, reason).await,
                None => false,
            };
            if approved {
                // Approved Ask → proceed like Allow.
                (true, None)
            } else {
                // Rejected / no live run → fail-closed deny (plan §3.3 step 3).
                audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
                (false, Some(BrokerResponse::deny(reason.clone())))
            }
        }
        PolicyDecision::Allow => (true, None),
    };

    if !proceed {
        // base_resp is always Some here.
        return base_resp.unwrap_or_else(|| BrokerResponse::deny("denied"));
    }

    if let Some(need) = cred_need {
        let Some(paths) = wrangler_paths else {
            let reason = token::CLOUDFLARE_WRANGLER_UNSUPPORTED;
            audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
            return BrokerResponse::deny(reason);
        };
        if need == policy::CredentialNeed::None {
            audit::audit_request(run_id, &req.tool, &req.argv, "allow", None);
            return BrokerResponse::allow_cloudflare_no_token(&paths);
        }
        let Some(meta) = cf_meta else {
            let reason = token::NO_CLOUDFLARE_ACCOUNT;
            audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
            return BrokerResponse::deny(reason);
        };
        return match token::resolve_cloudflare_token(&meta).await {
            Ok(cred) => {
                audit::audit_request(run_id, &req.tool, &req.argv, "allow", None);
                BrokerResponse::allow_cloudflare(&paths, Some(cred))
            }
            Err(code) => cloudflare_resolve_error_deny(app, &req, run_id, &code, &meta),
        };
    }

    if req.tool == "aws" {
        return match token::resolve_aws_credentials_for_project(
            db,
            &req.project_id,
            sels.aws.as_deref(),
        )
        .await
        {
            Ok(Some(resolved)) => {
                audit::audit_request(run_id, &req.tool, &req.argv, "allow", None);
                BrokerResponse::allow_aws(resolved)
            }
            Ok(None) => {
                let reason = "no AWS account linked for this project or credential unavailable";
                audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
                BrokerResponse::deny(reason)
            }
            Err(e) => aws_resolve_error_deny(app, &req, run_id, &e),
        };
    }

    if req.tool == "az" {
        return match token::resolve_azure_for_project(db, &req.project_id, sels.azure.as_deref())
            .await
        {
            Ok(Some(resolved)) => {
                audit::audit_request(run_id, &req.tool, &req.argv, "allow", None);
                BrokerResponse::allow_azure(resolved)
            }
            Ok(None) => {
                let reason =
                    "no Azure account linked for this project — link one in Devdy project settings";
                audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
                BrokerResponse::deny(reason)
            }
            Err(e) => azure_resolve_error_deny(app, &req, run_id, &e),
        };
    }

    // terraform rides on the project's linked cloud accounts: AWS (provider / S3
    // backend via env creds) and/or Azure (azurerm via Azure CLI auth). Allowed
    // when at least one is linked; every linked account must resolve.
    if req.tool == "terraform" {
        if let Some(aws_multi::MultiOutcome::Multi(plan)) = aws_multi {
            return terraform_multi_allow(db, resolver, app, &req, run_id, &sels, plan, conn).await;
        }
        let unmatched = match aws_multi {
            Some(aws_multi::MultiOutcome::Single { unmatched }) if !unmatched.is_empty() => {
                Some(unmatched)
            }
            _ => None,
        };
        let aws = match token::resolve_aws_credentials_for_project(
            db,
            &req.project_id,
            sels.aws.as_deref(),
        )
        .await
        {
            Ok(v) => v,
            Err(e) => return aws_resolve_error_deny(app, &req, run_id, &e),
        };
        let azure = match token::resolve_azure_for_project(
            db,
            &req.project_id,
            sels.azure.as_deref(),
        )
        .await
        {
            Ok(v) => v,
            Err(e) => return azure_resolve_error_deny(app, &req, run_id, &e),
        };
        if aws.is_none() && azure.is_none() {
            let reason =
                "no AWS or Azure account linked for this project or credential unavailable";
            audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
            return BrokerResponse::deny(reason);
        }
        audit::audit_request(run_id, &req.tool, &req.argv, "allow", None);
        let mut resp = BrokerResponse::allow_cloud(aws, azure);
        resp.aws_unmatched_profiles = unmatched;
        return resp;
    }

    // Is this a `git credential get` request? Only then do we return a username
    // for the git credential helper (with a provider-appropriate fallback).
    let is_credential = req.tool == "git"
        && req
            .argv
            .first()
            .map(|a| a.eq_ignore_ascii_case("credential"))
            .unwrap_or(false);

    // 4. Token resolution (fail-closed). The command may name one of the
    // project's enabled accounts; otherwise the default (or the run's pin) is used.
    let resolved =
        token::resolve_token_for_project(db, &req.project_id, &req.tool, req.host.as_deref(), sel)
            .await;
    match resolved {
        Ok(Some(resolved)) => {
            audit::audit_request(run_id, &req.tool, &req.argv, "allow", None);
            if is_credential {
                // username = real account username if present; else a provider
                // convention: github → `x-access-token`, gitlab → `oauth2`.
                let username = resolved
                    .username
                    .clone()
                    .unwrap_or_else(|| credential_username_fallback(&resolved.host));
                BrokerResponse::allow_credential(resolved.token, username)
            } else {
                BrokerResponse::allow_token(resolved.token, resolved.host)
            }
        }
        Ok(None) => {
            // Allow policy but no token → fail-closed deny (plan §3.3 / OQ#3).
            let reason = "no account linked for this project/host";
            audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
            BrokerResponse::deny(reason)
        }
        Err(e) if e.starts_with(token::UNKNOWN_GIT_ACCOUNT) => {
            // Lists enabled account labels/usernames only — no secret.
            audit::audit_request(
                run_id,
                &req.tool,
                &req.argv,
                "deny",
                Some(token::UNKNOWN_GIT_ACCOUNT),
            );
            BrokerResponse::deny(e)
        }
        Err(_) => {
            // Never surface the underlying error (may reference secrets).
            let reason = "token resolve error";
            audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
            BrokerResponse::deny(reason)
        }
    }
}

/// `az --subscription X` aimed at a subscription other than the linked
/// account's default (compared case-insensitively against its id and name)
/// upgrades an Allow to an Ask naming the target. The policy engine is pure, so
/// this check lives here where the linked account is known. No linked account →
/// unchanged (the resolve step denies anyway).
async fn az_subscription_guard(
    db: &Db,
    req: &BrokerRequest,
    decision: PolicyDecision,
) -> PolicyDecision {
    if matches!(decision, PolicyDecision::Deny { .. }) {
        return decision;
    }
    let Some(target) = policy::az_subscription_arg(&req.argv) else {
        return decision;
    };
    let Ok(Some(meta)) =
        token::pick_azure_account(db, &req.project_id, req.azure_account.as_deref()).await
    else {
        return decision;
    };
    let target_trim = target.trim();
    let is_default = [&meta.subscription_id, &meta.subscription_name]
        .into_iter()
        .flatten()
        .any(|v| v.trim().eq_ignore_ascii_case(target_trim));
    if is_default {
        return decision;
    }
    let reason = format!(
        "az targets subscription \"{target_trim}\", not the default subscription of Azure account \"{}\" — needs confirmation",
        meta.account_label
    );
    match decision {
        PolicyDecision::Ask { reason: r } => PolicyDecision::Ask {
            reason: format!("{r}; {reason}"),
        },
        _ => PolicyDecision::Ask { reason },
    }
}

/// Deny for a failed AWS credential resolve. An expired SSO session gets an
/// actionable, machine-detectable reason plus a user notification.
fn aws_resolve_error_deny(
    app: Option<&AppHandle>,
    req: &BrokerRequest,
    run_id: &str,
    err: &str,
) -> BrokerResponse {
    aws_resolve_error_deny_for(
        app,
        &req.project_id,
        run_id,
        &req.tool,
        &req.argv,
        err,
        None,
    )
}

/// [`aws_resolve_error_deny`] for an explicit audit tool/argv; `label` names
/// the account in the reason (several accounts may be in play).
fn aws_resolve_error_deny_for(
    app: Option<&AppHandle>,
    project_id: &str,
    run_id: &str,
    tool: &str,
    argv: &[String],
    err: &str,
    label: Option<&str>,
) -> BrokerResponse {
    if err.starts_with(token::UNKNOWN_CLOUD_ACCOUNT) {
        // Lists enabled account labels/ids only — no secret.
        audit::audit_request(
            run_id,
            tool,
            argv,
            "deny",
            Some(token::UNKNOWN_CLOUD_ACCOUNT),
        );
        return BrokerResponse::deny(err);
    }
    let which = label
        .map(|l| format!(" of AWS account \"{l}\""))
        .unwrap_or_default();
    if err == token::AWS_SSO_LOGIN_REQUIRED {
        // Actionable, machine-detectable reason: the linked SSO session
        // expired. The `aws_sso_login_required` prefix lets the UI offer
        // an in-app `aws sso login`; the text guides a human in the run.
        let reason = format!(
            "{}: AWS SSO session{which} expired — run `aws sso login` for the linked profile (Devdy can do this from AWS settings)",
            token::AWS_SSO_LOGIN_REQUIRED
        );
        audit::audit_request(
            run_id,
            tool,
            argv,
            "deny",
            Some(token::AWS_SSO_LOGIN_REQUIRED),
        );
        // Alert the user mid-run so they can re-login from AWS settings
        // without hunting through the run output for the cause.
        notify_sso_login_required(app, project_id);
        return BrokerResponse::deny(reason);
    }
    let reason = format!("AWS credential resolve error{which}");
    audit::audit_request(run_id, tool, argv, "deny", Some(&reason));
    BrokerResponse::deny(reason)
}

/// Allow a multi-account terraform command (already approved): check that
/// every account resolves (an expired SSO session is caught before terraform
/// starts), resolve Azure as usual, then create the grant — after the last
/// `.await`, in one synchronous step (see `aws_multi::register_grant`). The
/// run can end while the Ask prompt or an SSO resolve is pending, so its
/// liveness is re-checked right before the grant (same synchronous step).
#[allow(clippy::too_many_arguments)]
async fn terraform_multi_allow(
    db: &Db,
    resolver: &dyn ApproverResolver,
    app: Option<&AppHandle>,
    req: &BrokerRequest,
    run_id: &str,
    sels: &CloudSelectors,
    plan: aws_multi::AwsMultiPlan,
    conn: &mut aws_multi::ConnState,
) -> BrokerResponse {
    for a in &plan.accounts {
        match token::resolve_aws_credentials_for_project(db, &req.project_id, Some(&a.id)).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                let reason = format!(
                    "AWS account \"{}\": credential unavailable — only profile/SSO accounts can be used by terraform with several accounts",
                    a.account_label
                );
                audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(&reason));
                return BrokerResponse::deny(reason);
            }
            Err(e) => {
                return aws_resolve_error_deny_for(
                    app,
                    &req.project_id,
                    run_id,
                    &req.tool,
                    &req.argv,
                    &e,
                    Some(&a.account_label),
                );
            }
        }
    }
    let azure =
        match token::resolve_azure_for_project(db, &req.project_id, sels.azure.as_deref()).await {
            Ok(v) => v,
            Err(e) => return azure_resolve_error_deny(app, req, run_id, &e),
        };
    let sandbox_region = match token::resolve_aws_runtime_metadata(db, &req.project_id).await {
        Ok(Some(m)) if crate::aws_sandbox::valid_aws_region(&m.region) => Some(m.region),
        _ => None,
    };
    let audit_argv: Vec<String> = std::iter::once("grant".to_string())
        .chain(aws_multi::audit_accounts(&plan))
        .collect();
    let ids = plan.accounts.iter().map(|a| a.id.clone()).collect();
    // No `.await` from here on.
    if resolver.run_project(run_id).as_deref() != Some(req.project_id.as_str()) {
        let reason = format!(
            "{}: the run ended before the terraform command was approved",
            aws_multi::AWS_MULTI_SESSION
        );
        audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(&reason));
        return BrokerResponse::deny(reason);
    }
    let grant = aws_multi::register_grant(conn, run_id, &req.project_id, ids);
    audit::audit_request(run_id, &req.tool, &req.argv, "allow", None);
    audit::audit_request(run_id, "terraform-aws", &audit_argv, "allow", None);
    let mut resp = BrokerResponse::allow_cloud(None, azure);
    resp.aws_multi = Some(plan.into_resp(grant, sandbox_region));
    resp
}

/// Deny for a failed Azure account resolve. A dir without a signed-in session
/// gets an actionable, machine-detectable reason plus a user notification.
fn azure_resolve_error_deny(
    app: Option<&AppHandle>,
    req: &BrokerRequest,
    run_id: &str,
    err: &str,
) -> BrokerResponse {
    if err.starts_with(token::UNKNOWN_CLOUD_ACCOUNT) {
        // Lists enabled account labels/ids only — no secret.
        audit::audit_request(
            run_id,
            &req.tool,
            &req.argv,
            "deny",
            Some(token::UNKNOWN_CLOUD_ACCOUNT),
        );
        return BrokerResponse::deny(err);
    }
    if err == token::AZURE_LOGIN_REQUIRED {
        let reason = format!(
            "{}: the linked Azure account is not signed in — sign in again from Devdy → Settings → Azure",
            token::AZURE_LOGIN_REQUIRED
        );
        audit::audit_request(
            run_id,
            &req.tool,
            &req.argv,
            "deny",
            Some(token::AZURE_LOGIN_REQUIRED),
        );
        notify_login_required(
            app,
            &format!("azure:{}", req.project_id),
            "Azure sign-in required",
            "A run's Azure command was blocked. Open Devdy → Settings → Azure to sign in again.",
        );
        return BrokerResponse::deny(reason);
    }
    let reason = "Azure account resolve error";
    audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(reason));
    BrokerResponse::deny(reason)
}

/// The managed wrangler a wrangler call runs on, plus the empty config dir.
pub struct WranglerPaths {
    pub wrangler: crate::cloudflare::wrangler::ResolvedWrangler,
    pub empty_dir: PathBuf,
}

#[cfg(test)]
fn unsupported_wrangler_projects() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static S: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

fn wrangler_paths(_project_id: &str) -> Result<WranglerPaths, String> {
    #[cfg(test)]
    if unsupported_wrangler_projects()
        .lock()
        .unwrap()
        .contains(_project_id)
    {
        return Err("version 4.1.0 is not supported".into());
    }
    let wrangler = crate::cloudflare::wrangler::resolve_wrangler().map_err(|e| e.detail())?;
    let empty_dir = crate::cloudflare_sandbox::registered_empty_dir()
        .ok_or_else(|| "Cloudflare sandbox not initialized".to_string())?
        .to_path_buf();
    let _ = std::fs::create_dir_all(&empty_dir);
    Ok(WranglerPaths {
        wrangler,
        empty_dir,
    })
}

/// What a passed wrangler preflight hands on: the (possibly downgraded)
/// decision, the run's wrangler paths and the account metadata.
type WranglerPreflight = (
    PolicyDecision,
    Option<WranglerPaths>,
    Option<token::CloudflareRuntimeMetadata>,
);

/// wrangler checks BEFORE any approval prompt (and before any token is
/// minted): forbidden `.env` state, the managed wrangler version (every
/// command), and — for a command that needs a credential — the account
/// metadata and LOCAL login state only (`is_logged_in`, no wrangler run, no
/// refresh), plus the `account_id` guard. `Err` = the deny to send (boxed:
/// `BrokerResponse` is large and the Ok path is the common one).
async fn wrangler_preflight(
    db: &Db,
    app: Option<&AppHandle>,
    req: &BrokerRequest,
    run_id: &str,
    decision: PolicyDecision,
    need: policy::CredentialNeed,
) -> Result<WranglerPreflight, Box<BrokerResponse>> {
    if matches!(decision, PolicyDecision::Deny { .. }) {
        return Ok((decision, None, None));
    }
    let deny = |code: &str, reason: String| {
        audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(code));
        Box::new(BrokerResponse::deny(reason))
    };
    if req.cf_env_file_error == Some(true) {
        return Err(deny(
            token::CLOUDFLARE_ENV_FILE_UNREADABLE,
            format!(
                "{}: a project .env file could not be read or parsed, so it cannot be filtered — fix or remove it",
                token::CLOUDFLARE_ENV_FILE_UNREADABLE
            ),
        ));
    }
    let paths = wrangler_paths(&req.project_id).map_err(|detail| {
        deny(
            token::CLOUDFLARE_WRANGLER_UNSUPPORTED,
            format!("{}: {detail}", token::CLOUDFLARE_WRANGLER_UNSUPPORTED),
        )
    })?;
    if need == policy::CredentialNeed::None {
        // Meta / local commands: no account, no token — the shim keeps the
        // sentinel. The Allow / Ask decision itself is unchanged.
        return Ok((decision, Some(paths), None));
    }
    let selector = req
        .cloudflare_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let meta = match token::cloudflare_precheck(db, &req.project_id, selector).await {
        Ok(m) => m,
        Err(e) => {
            let code = e
                .split(':')
                .next()
                .unwrap_or("cloudflare_error")
                .to_string();
            if code == token::CLOUDFLARE_LOGIN_REQUIRED {
                notify_login_required(
                    app,
                    &format!("cloudflare:{}", req.project_id),
                    "Cloudflare sign-in required",
                    "A run's wrangler command was blocked. Open Devdy → Settings → Cloudflare to sign in again.",
                );
            }
            return Err(deny(&code, e));
        }
    };
    let decision = cloudflare_account_guard(decision, req.cf_config_account_id.as_deref(), &meta);
    Ok((decision, Some(paths), Some(meta)))
}

/// The wrangler config names an `account_id` other than the linked account's
/// Cloudflare account (wrangler prefers the config over CLOUDFLARE_ACCOUNT_ID):
/// an Allow becomes an Ask carrying a warning. Account binding is a default,
/// not a boundary — the OAuth token works for every account of the user.
fn cloudflare_account_guard(
    decision: PolicyDecision,
    config_account_id: Option<&str>,
    meta: &token::CloudflareRuntimeMetadata,
) -> PolicyDecision {
    let Some(target) = config_account_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return decision;
    };
    if meta
        .cf_account_id
        .as_deref()
        .is_some_and(|id| id.trim().eq_ignore_ascii_case(target))
    {
        return decision;
    }
    // The id comes from a project file: echo it only in the shape of a real
    // Cloudflare account id (32 hex chars), never arbitrary text.
    let shown = if target.len() == 32 && target.bytes().all(|b: u8| b.is_ascii_hexdigit()) {
        target.to_string()
    } else {
        "(invalid account_id)".to_string()
    };
    let warning = format!(
        "warning: the wrangler config targets Cloudflare account {shown}, not {} — needs confirmation",
        token::cloudflare_display(meta)
    );
    match decision {
        PolicyDecision::Ask { reason } => PolicyDecision::Ask {
            reason: format!("{reason}; {warning}"),
        },
        PolicyDecision::Allow => PolicyDecision::Ask { reason: warning },
        d => d,
    }
}

/// Deny for a failed Cloudflare token resolve (`code` = a
/// [`crate::cloudflare::token::CfTokenError`] code). Never forwards wrangler
/// output; a lost session also raises a (debounced) OS notification.
fn cloudflare_resolve_error_deny(
    app: Option<&AppHandle>,
    req: &BrokerRequest,
    run_id: &str,
    code: &str,
    meta: &token::CloudflareRuntimeMetadata,
) -> BrokerResponse {
    let label = &meta.account_label;
    let reason = match code {
        "cloudflare_login_required" => format!(
            "{code}: Cloudflare account \"{label}\" is not signed in — sign in again from Devdy → Settings → Cloudflare"
        ),
        "cloudflare_token_refresh_failed" => format!(
            "{code}: could not refresh the session of Cloudflare account \"{label}\" — check the network, or sign in again from Devdy → Settings → Cloudflare"
        ),
        "cloudflare_wrangler_unsupported" => format!(
            "{code}: the Devdy-managed wrangler is missing or unsupported — install / update it from Devdy → Settings → Cloudflare"
        ),
        "cloudflare_env_credential_leak" => format!(
            "{code}: wrangler answered with a non-OAuth credential; refusing (Devdy bug — please report)"
        ),
        "cloudflare_wrangler_error" => format!("{code}: wrangler failed to provide a token"),
        _ => "Cloudflare token resolve error".to_string(),
    };
    audit::audit_request(run_id, &req.tool, &req.argv, "deny", Some(code));
    if matches!(
        code,
        "cloudflare_login_required" | "cloudflare_token_refresh_failed"
    ) {
        notify_login_required(
            app,
            &format!("cloudflare:{}", req.project_id),
            "Cloudflare sign-in required",
            "A run's wrangler command was blocked. Open Devdy → Settings → Cloudflare to sign in again.",
        );
    }
    BrokerResponse::deny(reason)
}

/// Debounced OS notification prompting the user to refresh an expired AWS SSO
/// session. Fires at most once per project per debounce window so a burst of
/// failing `aws` calls in a run does not spam the user. No-op without an
/// `AppHandle` (unit tests). Carries no secret — only a generic hint.
fn notify_sso_login_required(app: Option<&AppHandle>, project_id: &str) {
    notify_login_required(
        app,
        project_id,
        "AWS SSO session expired",
        "A run's aws command was blocked. Open Devdy → Settings → AWS to sign in again.",
    );
}

/// Debounced (per `key`) OS notification for a cloud session that needs a new
/// sign-in. No-op without an `AppHandle` (unit tests).
/// Dropped while notifications are paused (the tray's "Pause notifications").
fn notify_login_required(app: Option<&AppHandle>, key: &str, title: &str, body: &str) {
    let Some(app) = app else {
        return;
    };
    if crate::commands::notifications::notifications_paused() {
        return;
    }
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    const DEBOUNCE: Duration = Duration::from_secs(60);
    static LAST: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    let map = LAST.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let mut guard = match map.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let now = Instant::now();
        if let Some(prev) = guard.get(key) {
            if now.duration_since(*prev) < DEBOUNCE {
                return;
            }
        }
        guard.insert(key.to_string(), now);
    }
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title(title).body(body).show();
}

/// Tools whose credentials are AWS / Azure / Cloudflare accounts.
fn is_cloud_tool(tool: &str) -> bool {
    matches!(tool, "aws" | "az" | "terraform" | "wrangler")
}

/// The cloud account selectors of one call.
#[derive(Debug, Default)]
struct CloudSelectors {
    aws: Option<String>,
    azure: Option<String>,
    cloudflare: Option<String>,
    /// wrangler only: the command needs a Cloudflare credential (an account is
    /// named in the prompt only then).
    cloudflare_required: bool,
}

/// The AWS / Azure account selectors of a cloud call. `aws --profile <p>`
/// selects the enabled account it names; a profile naming none is ignored with
/// a single enabled account (the old behavior) and denied with several, so a
/// call never silently runs as the wrong account. `Err` = deny reason.
async fn cloud_selectors(
    db: &Db,
    req: &BrokerRequest,
    cred_need: Option<policy::CredentialNeed>,
) -> Result<CloudSelectors, String> {
    let trimmed = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let mut aws = match req.tool.as_str() {
        "aws" | "terraform" => trimmed(&req.aws_account),
        _ => None,
    };
    let azure = match req.tool.as_str() {
        "az" | "terraform" => trimmed(&req.azure_account),
        _ => None,
    };
    if req.tool == "aws" && aws.is_none() {
        if let Some(profile) = trimmed(&req.aws_profile) {
            match token::pick_aws_account(db, &req.project_id, Some(&profile)).await {
                Ok(_) => aws = Some(profile),
                Err(e) if e.starts_with(token::UNKNOWN_CLOUD_ACCOUNT) => {
                    let several = token::aws_accounts_for(db, &req.project_id)
                        .await
                        .map(|a| a.len() > 1)
                        .unwrap_or(true);
                    if several {
                        return Err(e);
                    }
                }
                // DB error: the resolve step below fails closed.
                Err(_) => {}
            }
        }
    }
    let cloudflare_required = cred_need == Some(policy::CredentialNeed::Required);
    let cloudflare = match req.tool.as_str() {
        "wrangler" if cloudflare_required => trimmed(&req.cloudflare_account),
        _ => None,
    };
    Ok(CloudSelectors {
        aws,
        azure,
        cloudflare,
        cloudflare_required,
    })
}

/// `as AWS account "x"` (and/or Azure) for an approval prompt naming the
/// account(s) the call uses. `Ok(None)` when no account applies.
async fn cloud_ask_suffix(
    db: &Db,
    req: &BrokerRequest,
    sels: &CloudSelectors,
    multi: Option<&aws_multi::AwsMultiPlan>,
) -> Result<Option<String>, String> {
    let aws_sel = sels.aws.as_deref();
    let azure_sel = sels.azure.as_deref();
    let mut parts = Vec::new();
    if let Some(plan) = multi {
        // One prompt names the whole account set.
        parts.push(aws_multi::ask_suffix(plan));
    } else if matches!(req.tool.as_str(), "aws" | "terraform") {
        if let Some(a) = token::pick_aws_account(db, &req.project_id, aws_sel).await? {
            parts.push(format!("as AWS account {}", token::aws_display(&a)));
        }
    }
    if matches!(req.tool.as_str(), "az" | "terraform") {
        if let Some(a) = token::pick_azure_account(db, &req.project_id, azure_sel).await? {
            parts.push(format!("as Azure account {}", token::azure_display(&a)));
        }
    }
    if req.tool == "wrangler" && sels.cloudflare_required {
        if let Some(a) =
            token::pick_cloudflare_account(db, &req.project_id, sels.cloudflare.as_deref()).await?
        {
            parts.push(format!(
                "as Cloudflare account {}",
                token::cloudflare_display(&a)
            ));
        }
    }
    Ok(if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    })
}

/// Tools whose credentials are GitHub / GitLab accounts.
fn is_git_tool(tool: &str) -> bool {
    matches!(tool, "gh" | "github" | "glab" | "gitlab" | "git")
}

fn provider_name(provider: &str) -> &'static str {
    if provider == "github" {
        "GitHub"
    } else {
        "GitLab"
    }
}

/// Provider-appropriate git credential username when the account has none stored.
/// GitHub accepts any username with a PAT as password; the safe convention is
/// `x-access-token`. GitLab accepts `oauth2` + PAT as password. Gitlab is
/// detected by host (not github.com / api.github.com); everything else defaults
/// to the GitHub convention.
fn credential_username_fallback(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    if h == "github.com" || h == "api.github.com" || h.ends_with(".github.com") {
        "x-access-token".to_string()
    } else {
        "oauth2".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::approver::{Approver, DenyAllApprover, FixedApprover};
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// Test resolver: always returns the same approver regardless of `run_id`,
    /// so the existing round-trip tests exercise the approver branch directly.
    struct StaticResolver(Arc<dyn Approver>);

    #[async_trait]
    impl ApproverResolver for StaticResolver {
        async fn resolve(&self, _run_id: Option<&str>) -> Option<Arc<dyn Approver>> {
            Some(self.0.clone())
        }
    }

    async fn mem_db() -> Db {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE projects (id TEXT PRIMARY KEY, github_account_id TEXT, github_reviewer_account_id TEXT, gitlab_account_id TEXT, aws_account_id TEXT, azure_account_id TEXT, cloudflare_account_id TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE runs (id TEXT PRIMARY KEY, project_id TEXT, type TEXT, github_account_id TEXT, conductor_run_id TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE github_accounts (id TEXT PRIMARY KEY, label TEXT, username TEXT, email TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE gitlab_accounts (id TEXT PRIMARY KEY, label TEXT, host TEXT, username TEXT, email TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        for t in [
            "project_github_accounts",
            "project_gitlab_accounts",
            "project_aws_accounts",
            "project_azure_accounts",
            "project_cloudflare_accounts",
        ] {
            sqlx::query(&format!(
                "CREATE TABLE {t} (project_id TEXT, account_id TEXT, created_at TEXT)"
            ))
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "CREATE TABLE aws_accounts (id TEXT PRIMARY KEY, label TEXT, auth_method TEXT, account_id TEXT, arn TEXT, region TEXT, access_key_id TEXT, profile_name TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE azure_accounts (id TEXT PRIMARY KEY, label TEXT, tenant TEXT, tenant_id TEXT, subscription_id TEXT, subscription_name TEXT, user_name TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE cloudflare_accounts (id TEXT PRIMARY KEY, label TEXT, auth_method TEXT NOT NULL DEFAULT 'oauth', cf_account_id TEXT, cf_account_name TEXT, user_email TEXT, scopes TEXT, wrangler_version TEXT, tags TEXT, last_validated_at TEXT, created_at TEXT NOT NULL DEFAULT 'c')",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    async fn round_trip(db: Db, approver: Arc<dyn Approver>, req_json: &str) -> BrokerResponse {
        let v = round_trip_raw(db, approver, req_json).await;
        let field = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string());
        BrokerResponse {
            decision: v["decision"].as_str().unwrap().to_string(),
            reason: field("reason"),
            token: field("token"),
            host: field("host"),
            username: field("username"),
            aws_access_key_id: field("aws_access_key_id"),
            aws_secret_access_key: field("aws_secret_access_key"),
            aws_session_token: field("aws_session_token"),
            aws_profile: field("aws_profile"),
            aws_region: field("aws_region"),
            aws_account_label: field("aws_account_label"),
            azure_config_dir: field("azure_config_dir"),
            azure_tenant_id: field("azure_tenant_id"),
            azure_subscription_id: field("azure_subscription_id"),
            cloudflare_api_token: field("cloudflare_api_token"),
            cloudflare_account_id: field("cloudflare_account_id"),
            wrangler_node: field("wrangler_node"),
            wrangler_entry: field("wrangler_entry"),
            dotenv_entry: field("dotenv_entry"),
            dotenv_expand_entry: field("dotenv_expand_entry"),
            cloudflare_empty_dir: field("cloudflare_empty_dir"),
            ..Default::default()
        }
    }

    /// The broker's response line as the shim receives it (raw JSON).
    async fn round_trip_raw(
        db: Db,
        approver: Arc<dyn Approver>,
        req_json: &str,
    ) -> serde_json::Value {
        let socket_label = uuid::Uuid::new_v4().to_string();
        let resolver: Arc<dyn ApproverResolver> = Arc::new(StaticResolver(approver));
        let handle = start_broker(
            db,
            BrokerConfig {
                socket_label,
                resolver,
                app: None,
            },
        )
        .await
        .unwrap();
        let stream = UnixStream::connect(&handle.path).await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut line = req_json.to_string();
        line.push('\n');
        w.write_all(line.as_bytes()).await.unwrap();
        w.flush().await.unwrap();
        let mut lines = BufReader::new(r).lines();
        let resp_line = lines.next_line().await.unwrap().unwrap();
        serde_json::from_str(&resp_line).unwrap()
    }

    /// Register a test Azure account root (process-wide, first call wins) and
    /// return it.
    fn test_azure_root() -> std::path::PathBuf {
        crate::azure_sandbox::init_accounts_root(
            &std::env::temp_dir().join("devdy-broker-test-app"),
        );
        crate::azure_sandbox::registered_accounts_root()
            .unwrap()
            .to_path_buf()
    }

    /// Insert an Azure account linked to `project_id`; when `logged_in`, write a
    /// signed-in `azureProfile.json` into its config dir. Returns the dir.
    async fn link_azure(db: &Db, project_id: &str, logged_in: bool) -> std::path::PathBuf {
        let account_id = uuid::Uuid::new_v4().to_string();
        let dir = test_azure_root().join(&account_id);
        let _ = std::fs::remove_dir_all(&dir);
        if logged_in {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("azureProfile.json"),
                b"\xEF\xBB\xBF{\"subscriptions\": [{\"id\": \"sub-1\"}]}",
            )
            .unwrap();
        }
        sqlx::query("INSERT INTO azure_accounts (id, label, tenant_id, subscription_id, subscription_name) VALUES (?, 'Az', 'ten-1', 'sub-1', 'Dev')")
            .bind(&account_id)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO projects (id, azure_account_id) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET azure_account_id = excluded.azure_account_id")
            .bind(project_id)
            .bind(&account_id)
            .execute(db)
            .await
            .unwrap();
        dir
    }

    #[tokio::test]
    async fn round_trip_az_no_account_is_deny() {
        let db = mem_db().await;
        sqlx::query("INSERT INTO projects (id) VALUES ('p1')")
            .execute(&db)
            .await
            .unwrap();
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"az","argv":["account","show"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.reason.unwrap().contains("no Azure account linked"));
        assert!(resp.azure_config_dir.is_none());
    }

    #[tokio::test]
    async fn round_trip_az_not_logged_in_is_login_required() {
        let db = mem_db().await;
        link_azure(&db, "p1", false).await;
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"az","argv":["group","list"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp
            .reason
            .unwrap()
            .starts_with(token::AZURE_LOGIN_REQUIRED));
        assert!(resp.azure_config_dir.is_none());
    }

    #[tokio::test]
    async fn round_trip_az_allow_returns_account_dir() {
        let db = mem_db().await;
        let dir = link_azure(&db, "p1", true).await;
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"az","argv":["vm","list","--resource-group","show"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_eq!(
            resp.azure_config_dir.as_deref(),
            Some(dir.to_str().unwrap())
        );
        assert_eq!(resp.azure_tenant_id.as_deref(), Some("ten-1"));
        assert_eq!(resp.azure_subscription_id.as_deref(), Some("sub-1"));
        assert!(resp.aws_access_key_id.is_none() && resp.token.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn round_trip_az_policy_deny_before_resolve() {
        let db = mem_db().await;
        let dir = link_azure(&db, "p1", true).await;
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(true)),
            r#"{"project_id":"p1","tool":"az","argv":["account","set","--subscription","other"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.azure_config_dir.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn round_trip_az_other_subscription_asks() {
        let db = mem_db().await;
        let dir = link_azure(&db, "p1", true).await;
        // Different subscription → Ask; the approver rejects → deny.
        let resp = round_trip(
            db.clone(),
            Arc::new(FixedApprover(false)),
            r#"{"project_id":"p1","tool":"az","argv":["vm","list","--subscription","other-sub"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.reason.unwrap().contains("other-sub"));
        // Same subscription by id (case-insensitive) or by name → plain Allow,
        // even with an approver that rejects everything.
        for argv in [
            r#"["vm","list","--subscription","SUB-1"]"#,
            r#"["vm","list","--subscription=dev"]"#,
        ] {
            let resp = round_trip(
                db.clone(),
                Arc::new(FixedApprover(false)),
                &format!(r#"{{"project_id":"p1","tool":"az","argv":{argv}}}"#),
            )
            .await;
            assert_eq!(resp.decision, "allow", "argv={argv}");
        }
        // Approved Ask proceeds and returns the account dir.
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(true)),
            r#"{"project_id":"p1","tool":"az","argv":["vm","list","--subscription","other-sub"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "allow");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn round_trip_terraform_azure_only_is_allow() {
        let db = mem_db().await;
        let dir = link_azure(&db, "p1", true).await;
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"terraform","argv":["plan"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_eq!(
            resp.azure_config_dir.as_deref(),
            Some(dir.to_str().unwrap())
        );
        assert_eq!(resp.azure_subscription_id.as_deref(), Some("sub-1"));
        assert!(resp.aws_access_key_id.is_none());
        assert!(resp.aws_region.is_none());
        // terraform never receives Cloudflare credentials in v1.
        assert!(resp.cloudflare_api_token.is_none() && resp.wrangler_node.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn round_trip_terraform_external_code_asks() {
        let db = mem_db().await;
        let dir = link_azure(&db, "p1", true).await;
        // Flag set → plan becomes Ask; a rejecting approver turns it into deny
        // with the escalation reason and no credentials.
        let resp = round_trip(
            db.clone(),
            Arc::new(FixedApprover(false)),
            r#"{"project_id":"p1","tool":"terraform","argv":["plan"],"tf_external_code":true,"tf_external_hits":["main.tf:data.external"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.reason.unwrap().contains("data.external in main.tf"));
        assert!(resp.azure_config_dir.is_none());
        // Approved → proceeds with credentials.
        let resp = round_trip(
            db.clone(),
            Arc::new(FixedApprover(true)),
            r#"{"project_id":"p1","tool":"terraform","argv":["plan"],"tf_external_code":true}"#,
        )
        .await;
        assert_eq!(resp.decision, "allow");
        // Field absent (older shim) → plain Allow without asking.
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(false)),
            r#"{"project_id":"p1","tool":"terraform","argv":["plan"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "allow");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn round_trip_terraform_nothing_linked_is_deny() {
        let db = mem_db().await;
        sqlx::query("INSERT INTO projects (id) VALUES ('p1')")
            .execute(&db)
            .await
            .unwrap();
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"terraform","argv":["plan"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.azure_config_dir.is_none() && resp.aws_access_key_id.is_none());
    }

    #[tokio::test]
    async fn round_trip_terraform_azure_not_logged_in_is_deny() {
        let db = mem_db().await;
        link_azure(&db, "p1", false).await;
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"terraform","argv":["plan"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp
            .reason
            .unwrap()
            .starts_with(token::AZURE_LOGIN_REQUIRED));
    }

    #[tokio::test]
    async fn round_trip_deny_on_denylist() {
        let db = mem_db().await;
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"gh","argv":["auth","token"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.token.is_none());
    }

    #[tokio::test]
    async fn round_trip_ask_auto_denied() {
        let db = mem_db().await;
        // gh pr create → Ask; FixedApprover(false) → deny (no token).
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(false)),
            r#"{"project_id":"p1","tool":"gh","argv":["pr","create"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.token.is_none());
    }

    // The shim hangs up while its `Ask` is still waiting on the user (e.g. the
    // Bash call running it timed out): the pending approval must be abandoned
    // (its future dropped → prompt withdrawn), not left waiting for hours.
    #[tokio::test]
    async fn ask_is_abandoned_when_requester_disconnects() {
        struct Dropped(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        struct WaitForever(Arc<std::sync::atomic::AtomicBool>);
        #[async_trait]
        impl Approver for WaitForever {
            async fn approve(&self, _req: &BrokerRequest, _reason: &str) -> bool {
                let _flag = Dropped(self.0.clone());
                std::future::pending::<()>().await;
                true
            }
        }
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let db = mem_db().await;
        let resolver: Arc<dyn ApproverResolver> =
            Arc::new(StaticResolver(Arc::new(WaitForever(dropped.clone()))));
        let handle = start_broker(
            db,
            BrokerConfig {
                socket_label: uuid::Uuid::new_v4().to_string(),
                resolver,
                app: None,
            },
        )
        .await
        .unwrap();
        let mut stream = UnixStream::connect(&handle.path).await.unwrap();
        stream
            .write_all(b"{\"project_id\":\"p1\",\"tool\":\"gh\",\"argv\":[\"pr\",\"create\"]}\n")
            .await
            .unwrap();
        stream.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !dropped.load(std::sync::atomic::Ordering::SeqCst),
            "still waiting while connected"
        );
        drop(stream);
        for _ in 0..50 {
            if dropped.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("approval was not abandoned after the requester disconnected");
    }

    #[tokio::test]
    async fn round_trip_ask_no_live_run_is_deny() {
        // Resolver returns None (run ended / no run_id) → Ask must fail-closed
        // deny WITHOUT consulting any approver. This is the singleton-broker
        // guarantee: a write issued outside a live run is never auto-approved.
        struct NoneResolver;
        #[async_trait]
        impl ApproverResolver for NoneResolver {
            async fn resolve(&self, _run_id: Option<&str>) -> Option<Arc<dyn Approver>> {
                None
            }
        }
        let db = mem_db().await;
        let socket_label = uuid::Uuid::new_v4().to_string();
        let resolver: Arc<dyn ApproverResolver> = Arc::new(NoneResolver);
        let handle = start_broker(
            db,
            BrokerConfig {
                socket_label,
                resolver,
                app: None,
            },
        )
        .await
        .unwrap();
        let stream = UnixStream::connect(&handle.path).await.unwrap();
        let (r, mut w) = stream.into_split();
        w.write_all(b"{\"project_id\":\"p1\",\"tool\":\"gh\",\"argv\":[\"issue\",\"comment\"]}\n")
            .await
            .unwrap();
        w.flush().await.unwrap();
        let mut lines = BufReader::new(r).lines();
        let resp_line = lines.next_line().await.unwrap().unwrap();
        let v: serde_json::Value = serde_json::from_str(&resp_line).unwrap();
        assert_eq!(v["decision"].as_str().unwrap(), "deny");
        assert!(v.get("token").and_then(|x| x.as_str()).is_none());
    }

    #[tokio::test]
    async fn round_trip_allow_but_no_token_is_deny() {
        let db = mem_db().await;
        sqlx::query("INSERT INTO projects (id) VALUES ('p1')")
            .execute(&db)
            .await
            .unwrap();
        // gh pr list → Allow policy, but no account linked → fail-closed deny.
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"gh","argv":["pr","list"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.token.is_none());
    }

    #[tokio::test]
    async fn round_trip_gh_ai_trace_hits_are_denied() {
        let db = mem_db().await;
        sqlx::query("INSERT INTO projects (id) VALUES ('p1')")
            .execute(&db)
            .await
            .unwrap();
        // A write the approver would accept is still denied, with the hit in the
        // reason, and the approver is never asked.
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(true)),
            r#"{"project_id":"p1","tool":"gh","argv":["pr","create"],"ai_trace_hits":["ai-trailer in --body: \"Co-Authored-By: Claude\""]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        let reason = resp.reason.unwrap();
        assert!(reason.contains("AI traces"), "{reason}");
        assert!(reason.contains("Co-Authored-By: Claude"), "{reason}");
        assert!(resp.token.is_none());
    }

    #[tokio::test]
    async fn round_trip_aws_profile_unresolvable_is_deny() {
        // A `profile` account now mints fresh temporary credentials via the real
        // `aws` CLI. A profile that does not exist on this machine cannot be
        // resolved, so the broker fail-closed denies and leaks no secret fields.
        // (Deterministic across environments: `aws` either is missing or cannot
        // find the fake profile — both yield deny.)
        let db = mem_db().await;
        sqlx::query("INSERT INTO aws_accounts (id, label, auth_method, account_id, arn, region, profile_name) VALUES ('aws1','Work','profile','123456789012','arn:aws:iam::123456789012:user/dev','ap-northeast-1','devdy-nonexistent-profile-xyz')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO projects (id, aws_account_id) VALUES ('p1','aws1')")
            .execute(&db)
            .await
            .unwrap();
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"aws","argv":["sts","get-caller-identity"]}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.aws_access_key_id.is_none());
        assert!(resp.aws_secret_access_key.is_none());
        assert!(resp.aws_session_token.is_none());
        assert!(resp.token.is_none());
    }

    #[tokio::test]
    async fn round_trip_malformed_is_deny() {
        let db = mem_db().await;
        let resp = round_trip(db, Arc::new(DenyAllApprover), "not json").await;
        assert_eq!(resp.decision, "deny");
    }

    // ---- AC1/AC4: git credential get branch ----

    #[test]
    fn credential_username_fallback_by_provider() {
        assert_eq!(credential_username_fallback("github.com"), "x-access-token");
        assert_eq!(
            credential_username_fallback("api.github.com"),
            "x-access-token"
        );
        assert_eq!(credential_username_fallback("gitlab.com"), "oauth2");
        assert_eq!(credential_username_fallback("gitlab.example.com"), "oauth2");
    }

    #[tokio::test]
    async fn credential_get_no_account_is_deny_fail_closed() {
        let db = mem_db().await;
        sqlx::query("INSERT INTO projects (id) VALUES ('p1')")
            .execute(&db)
            .await
            .unwrap();
        // `credential get` is Allow by policy, but no linked account → fail-closed
        // deny (helper then prints nothing → git auth fails, run survives).
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"git","argv":["credential","get"],"host":"github.com"}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.token.is_none());
        assert!(resp.username.is_none());
    }

    #[tokio::test]
    async fn credential_get_spoofed_host_is_deny() {
        let db = mem_db().await;
        // Link a github account so a matching host would resolve — but spoofed
        // host must be rejected at resolve_git (host allowlist), yielding deny.
        sqlx::query(
            "INSERT INTO github_accounts (id, label, username) VALUES ('gh1','work','ghuser')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO projects (id, github_account_id) VALUES ('p1','gh1')")
            .execute(&db)
            .await
            .unwrap();
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"git","argv":["credential","get"],"host":"github.attacker.io"}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.token.is_none());
    }

    #[tokio::test]
    async fn socket_cleaned_up_on_drop() {
        let db = mem_db().await;
        let socket_label = uuid::Uuid::new_v4().to_string();
        let resolver: Arc<dyn ApproverResolver> =
            Arc::new(StaticResolver(Arc::new(DenyAllApprover)));
        let handle = start_broker(
            db,
            BrokerConfig {
                socket_label,
                resolver,
                app: None,
            },
        )
        .await
        .unwrap();
        let path = handle.path.clone();
        assert!(path.exists());
        drop(handle);
        // Give the abort + remove a moment.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!path.exists(), "socket file should be removed on drop");
    }

    // ---- several enabled git accounts ----

    /// Approves and records each prompt's reason.
    #[derive(Default)]
    struct RecordingApprover(std::sync::Mutex<Vec<String>>);

    #[async_trait]
    impl Approver for RecordingApprover {
        async fn approve(&self, _req: &BrokerRequest, reason: &str) -> bool {
            self.0.lock().unwrap().push(reason.to_string());
            true
        }
    }

    async fn seed_two_github_accounts(db: &Db) {
        for sql in [
            "INSERT INTO github_accounts (id, label, username) VALUES ('gh1', 'main', 'author'), ('gh2', 'work', 'worker')",
            "INSERT INTO projects (id, github_account_id) VALUES ('p1', 'gh1')",
            "INSERT INTO project_github_accounts (project_id, account_id) VALUES ('p1', 'gh1'), ('p1', 'gh2')",
        ] {
            sqlx::query(sql).execute(db).await.unwrap();
        }
    }

    #[tokio::test]
    async fn unknown_git_account_is_denied_before_asking() {
        let db = mem_db().await;
        seed_two_github_accounts(&db).await;
        let approver = Arc::new(RecordingApprover::default());
        let resp = round_trip(
            db,
            approver.clone(),
            r#"{"project_id":"p1","tool":"gh","argv":["pr","merge","1"],"account":"nobody"}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        let reason = resp.reason.unwrap();
        assert!(reason.starts_with(token::UNKNOWN_GIT_ACCOUNT), "{reason}");
        assert!(reason.contains("\"work\" (@worker)"), "{reason}");
        assert!(
            approver.0.lock().unwrap().is_empty(),
            "the user must not be asked"
        );
    }

    #[tokio::test]
    async fn ask_names_the_picked_account() {
        let db = mem_db().await;
        seed_two_github_accounts(&db).await;
        let approver = Arc::new(RecordingApprover::default());
        let _ = round_trip(
            db,
            approver.clone(),
            r#"{"project_id":"p1","tool":"gh","argv":["pr","merge","1"],"account":"@worker"}"#,
        )
        .await;
        let reasons = approver.0.lock().unwrap().clone();
        assert_eq!(reasons.len(), 1);
        assert!(
            reasons[0].ends_with("(as GitHub account \"work\" (@worker))"),
            "{reasons:?}"
        );
    }

    // ---- several enabled cloud accounts ----

    /// Link a second, signed-in Azure account ("Prod", sub-2) as an enabled,
    /// non-default account of `project_id`. Returns its dir.
    async fn enable_second_azure(db: &Db, project_id: &str) -> std::path::PathBuf {
        let account_id = uuid::Uuid::new_v4().to_string();
        let dir = test_azure_root().join(&account_id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("azureProfile.json"),
            b"{\"subscriptions\": [{\"id\": \"sub-2\"}]}",
        )
        .unwrap();
        sqlx::query("INSERT INTO azure_accounts (id, label, tenant_id, subscription_id, subscription_name) VALUES (?, 'Prod', 'ten-2', 'sub-2', 'Production')")
            .bind(&account_id)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO project_azure_accounts (project_id, account_id) VALUES (?, ?)")
            .bind(project_id)
            .bind(&account_id)
            .execute(db)
            .await
            .unwrap();
        dir
    }

    #[tokio::test]
    async fn az_picks_the_named_azure_account() {
        let db = mem_db().await;
        let default_dir = link_azure(&db, "p1", true).await;
        let prod_dir = enable_second_azure(&db, "p1").await;
        let resp = round_trip(
            db.clone(),
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"az","argv":["group","list"],"azure_account":"prod"}"#,
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_eq!(
            resp.azure_config_dir.as_deref(),
            Some(prod_dir.to_str().unwrap())
        );
        assert_eq!(resp.azure_subscription_id.as_deref(), Some("sub-2"));
        // The picked account's own subscription needs no confirmation.
        let resp = round_trip(
            db.clone(),
            Arc::new(FixedApprover(false)),
            r#"{"project_id":"p1","tool":"az","argv":["vm","list","--subscription","sub-2"],"azure_account":"Prod"}"#,
        )
        .await;
        assert_eq!(resp.decision, "allow");
        // No selector → the default account.
        let resp = round_trip(
            db,
            Arc::new(DenyAllApprover),
            r#"{"project_id":"p1","tool":"az","argv":["group","list"]}"#,
        )
        .await;
        assert_eq!(
            resp.azure_config_dir.as_deref(),
            Some(default_dir.to_str().unwrap())
        );
        let _ = std::fs::remove_dir_all(default_dir);
        let _ = std::fs::remove_dir_all(prod_dir);
    }

    #[tokio::test]
    async fn unknown_azure_account_is_denied_before_asking() {
        let db = mem_db().await;
        let dir = link_azure(&db, "p1", true).await;
        let approver = Arc::new(RecordingApprover::default());
        let resp = round_trip(
            db,
            approver.clone(),
            r#"{"project_id":"p1","tool":"terraform","argv":["apply"],"azure_account":"nobody"}"#,
        )
        .await;
        assert_eq!(resp.decision, "deny");
        let reason = resp.reason.unwrap();
        assert!(reason.starts_with(token::UNKNOWN_CLOUD_ACCOUNT), "{reason}");
        assert!(reason.contains("\"Az\" (Dev)"), "{reason}");
        assert!(resp.azure_config_dir.is_none());
        assert!(
            approver.0.lock().unwrap().is_empty(),
            "the user must not be asked"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn seed_aws_accounts(db: &Db, n: usize) {
        for (id, label, acct) in [
            ("aws1", "main", "111111111111"),
            ("aws2", "prod", "222222222222"),
        ]
        .into_iter()
        .take(n)
        {
            sqlx::query("INSERT INTO aws_accounts (id, label, auth_method, account_id, region, profile_name) VALUES (?, ?, 'keys', ?, 'ap-1', ?)")
                .bind(id)
                .bind(label)
                .bind(acct)
                .bind(format!("{label}-profile"))
                .execute(db)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO project_aws_accounts (project_id, account_id) VALUES ('p1', ?)",
            )
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        }
        sqlx::query("INSERT INTO projects (id, aws_account_id) VALUES ('p1', 'aws1')")
            .execute(db)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unknown_aws_account_is_denied_before_asking() {
        let db = mem_db().await;
        seed_aws_accounts(&db, 2).await;
        for req in [
            r#"{"project_id":"p1","tool":"aws","argv":["s3","rm","s3://b/k"],"aws_account":"nobody"}"#,
            // With several accounts, a --profile naming none is refused too.
            r#"{"project_id":"p1","tool":"aws","argv":["s3","rm","s3://b/k"],"aws_profile":"stray"}"#,
        ] {
            let approver = Arc::new(RecordingApprover::default());
            let resp = round_trip(db.clone(), approver.clone(), req).await;
            assert_eq!(resp.decision, "deny");
            let reason = resp.reason.unwrap();
            assert!(reason.starts_with(token::UNKNOWN_CLOUD_ACCOUNT), "{reason}");
            assert!(reason.contains("\"prod\" (222222222222)"), "{reason}");
            assert!(
                approver.0.lock().unwrap().is_empty(),
                "the user must not be asked"
            );
        }
    }

    #[tokio::test]
    async fn aws_ask_names_the_picked_account() {
        let db = mem_db().await;
        seed_aws_accounts(&db, 2).await;
        for (req, want) in [
            (
                r#"{"project_id":"p1","tool":"aws","argv":["s3","rm","s3://b/k"],"aws_account":"222222222222"}"#,
                "prod",
            ),
            (
                r#"{"project_id":"p1","tool":"aws","argv":["s3","rm","s3://b/k"],"aws_profile":"prod-profile"}"#,
                "prod",
            ),
            (
                r#"{"project_id":"p1","tool":"aws","argv":["s3","rm","s3://b/k"]}"#,
                "main",
            ),
        ] {
            let approver = Arc::new(RecordingApprover::default());
            let _ = round_trip(db.clone(), approver.clone(), req).await;
            let reasons = approver.0.lock().unwrap().clone();
            assert_eq!(reasons.len(), 1, "{req}");
            assert!(
                reasons[0].contains(&format!("(as AWS account \"{want}\"")),
                "{reasons:?}"
            );
        }
    }

    #[tokio::test]
    async fn stray_aws_profile_is_ignored_with_one_account() {
        let db = mem_db().await;
        seed_aws_accounts(&db, 1).await;
        let approver = Arc::new(RecordingApprover::default());
        let _ = round_trip(
            db,
            approver.clone(),
            r#"{"project_id":"p1","tool":"aws","argv":["s3","rm","s3://b/k"],"aws_profile":"stray"}"#,
        )
        .await;
        let reasons = approver.0.lock().unwrap().clone();
        assert_eq!(reasons.len(), 1);
        assert!(
            reasons[0].contains("(as AWS account \"main\""),
            "{reasons:?}"
        );
    }

    // ---- wrangler (Cloudflare) ----

    use crate::cloudflare::token::test_support::{write_state, FakeWrangler, Refresh};

    /// Register the test Cloudflare roots + fake managed install (once).
    fn test_cloudflare_root() -> std::path::PathBuf {
        crate::cloudflare_sandbox::init_accounts_root(
            &std::env::temp_dir().join("devdy-broker-test-app"),
        );
        crate::cloudflare::wrangler::test_support::registered_fake_install();
        crate::cloudflare_sandbox::registered_accounts_root()
            .unwrap()
            .to_path_buf()
    }

    /// Link a Cloudflare account ("CF", Cloudflare account cf-1 "Main") as the
    /// project's default. `logged_in` writes a session valid for an hour.
    async fn link_cloudflare(
        db: &Db,
        project_id: &str,
        logged_in: bool,
        validated: bool,
    ) -> (std::path::PathBuf, Arc<FakeWrangler>) {
        let account_id = uuid::Uuid::new_v4().to_string();
        let dir = test_cloudflare_root().join(&account_id);
        crate::cloudflare_sandbox::create_account_dir(&dir).unwrap();
        if logged_in {
            write_state(
                &dir,
                "CF-ACCESS-TOKEN",
                chrono::Utc::now() + chrono::Duration::hours(1),
                Some("CF-REFRESH"),
            );
        }
        let fake = FakeWrangler::new(Refresh::Fail);
        crate::cloudflare::token::set_test_runner(&dir, fake.clone());
        let (cf_id, cf_name) = if validated {
            (Some("cf-1"), Some("Main"))
        } else {
            (None, None)
        };
        sqlx::query("INSERT INTO cloudflare_accounts (id, label, cf_account_id, cf_account_name, user_email) VALUES (?, 'CF', ?, ?, 'me@example.com')")
            .bind(&account_id)
            .bind(cf_id)
            .bind(cf_name)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO projects (id, cloudflare_account_id) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET cloudflare_account_id = excluded.cloudflare_account_id")
            .bind(project_id)
            .bind(&account_id)
            .execute(db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO project_cloudflare_accounts (project_id, account_id) VALUES (?, ?)",
        )
        .bind(project_id)
        .bind(&account_id)
        .execute(db)
        .await
        .unwrap();
        (dir, fake)
    }

    fn wrangler_req(project: &str, argv: &str, extra: &str) -> String {
        format!(r#"{{"project_id":"{project}","tool":"wrangler","argv":{argv}{extra}}}"#)
    }

    fn assert_paths(resp: &BrokerResponse) {
        for (name, v) in [
            ("wrangler_node", &resp.wrangler_node),
            ("wrangler_entry", &resp.wrangler_entry),
            ("dotenv_entry", &resp.dotenv_entry),
            ("dotenv_expand_entry", &resp.dotenv_expand_entry),
            ("cloudflare_empty_dir", &resp.cloudflare_empty_dir),
        ] {
            let v = v.as_deref().unwrap_or_else(|| panic!("{name} missing"));
            assert!(std::path::Path::new(v).is_absolute(), "{name}={v}");
        }
        assert!(resp
            .wrangler_entry
            .as_deref()
            .unwrap()
            .ends_with("node_modules/wrangler/bin/wrangler.js"));
    }

    /// Approves and records, at approval time, how many token resolves the
    /// fake wrangler had seen (must be 0: tokens only after approval).
    struct CountingApprover {
        fake: Arc<FakeWrangler>,
        approve: bool,
        seen: std::sync::Mutex<Vec<(String, usize)>>,
    }

    #[async_trait]
    impl Approver for CountingApprover {
        async fn approve(&self, _req: &BrokerRequest, reason: &str) -> bool {
            self.seen
                .lock()
                .unwrap()
                .push((reason.to_string(), self.fake.auth_calls()));
            self.approve
        }
    }

    fn counting(fake: &Arc<FakeWrangler>, approve: bool) -> Arc<CountingApprover> {
        Arc::new(CountingApprover {
            fake: fake.clone(),
            approve,
            seen: Default::default(),
        })
    }

    /// Invariants 6 + 13: 4 combinations Allow/Ask(approved) × None/Required,
    /// plus a rejected Ask; resolve count 0 for None / Deny, 1 for Required, and
    /// always 0 before the approval.
    #[tokio::test]
    async fn wrangler_credential_need_drives_resolution() {
        let db = mem_db().await;
        let (dir, fake) = link_cloudflare(&db, "p1", true, true).await;

        // Allow + None (`types`): no token, sentinel kept, no resolve.
        let resp = round_trip(
            db.clone(),
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["types"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_paths(&resp);
        assert!(resp.cloudflare_api_token.is_none() && resp.cloudflare_account_id.is_none());
        assert_eq!(fake.auth_calls(), 0);

        // Ask + None approved (`tunnel quick-start`): no token, no resolve.
        let ap = counting(&fake, true);
        let resp = round_trip(
            db.clone(),
            ap.clone(),
            &wrangler_req("p1", r#"["tunnel","quick-start"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert!(resp.cloudflare_api_token.is_none());
        assert_eq!(ap.seen.lock().unwrap().len(), 1);
        assert!(
            !ap.seen.lock().unwrap()[0].0.contains("Cloudflare account"),
            "None: no account in the prompt"
        );
        assert_eq!(fake.auth_calls(), 0);

        // Allow + Required (`whoami`): one resolve, token + account id.
        let resp = round_trip(
            db.clone(),
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["whoami"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_paths(&resp);
        assert_eq!(
            resp.cloudflare_api_token.as_deref(),
            Some("CF-ACCESS-TOKEN")
        );
        assert_eq!(resp.cloudflare_account_id.as_deref(), Some("cf-1"));
        assert_eq!(fake.auth_calls(), 1);
        crate::cloudflare::token::invalidate(dir.file_name().unwrap().to_str().unwrap());

        // Ask + Required (`deploy`) rejected: denied, no resolve.
        let ap = counting(&fake, false);
        let resp = round_trip(
            db.clone(),
            ap.clone(),
            &wrangler_req("p1", r#"["deploy"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.cloudflare_api_token.is_none() && resp.wrangler_node.is_none());
        assert_eq!(fake.auth_calls(), 1);

        // Ask + Required approved: 0 resolves at approval time, 1 after.
        let ap = counting(&fake, true);
        let resp = round_trip(
            db.clone(),
            ap.clone(),
            &wrangler_req("p1", r#"["deploy"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_eq!(
            resp.cloudflare_api_token.as_deref(),
            Some("CF-ACCESS-TOKEN")
        );
        let seen = ap.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].1, 1,
            "no resolve before the approval (count unchanged)"
        );
        assert!(
            seen[0].0.ends_with("(as Cloudflare account \"CF\" (Main))"),
            "{seen:?}"
        );
        assert_eq!(fake.auth_calls(), 2);

        // Deny (`login`): nothing resolved, no paths.
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(true)),
            &wrangler_req("p1", r#"["login"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.wrangler_node.is_none() && resp.cloudflare_api_token.is_none());
        assert_eq!(fake.auth_calls(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shim ↔ broker wire (contracts §2), checked against the shim sources
    /// themselves: every field `wrangler-shim.mjs` requires or reads from an
    /// allow is in the real broker's raw response, and every request field
    /// `shim.mjs` sets for wrangler reaches the broker.
    #[tokio::test]
    async fn wrangler_wire_matches_the_shim_field_names() {
        const WRANGLER_SHIM: &str = include_str!("../../../../sidecar-proxy/wrangler-shim.mjs");
        const SHIM: &str = include_str!("../../../../sidecar-proxy/shim.mjs");

        // `export const WRANGLER_REQUIRED_FIELDS = ['a', 'b', …]`
        let decl = WRANGLER_SHIM
            .lines()
            .find(|l| l.contains("WRANGLER_REQUIRED_FIELDS = ["))
            .expect("WRANGLER_REQUIRED_FIELDS in wrangler-shim.mjs");
        let list = &decl[decl.find('[').unwrap() + 1..decl.rfind(']').unwrap()];
        let required: Vec<&str> = list
            .split(',')
            .map(|f| f.trim().trim_matches('\''))
            .filter(|f| !f.is_empty())
            .collect();
        assert_eq!(required.len(), 5, "{required:?}");
        // Optional fields the child env reads (`resp.<name>`).
        let mut read: Vec<String> = Vec::new();
        for part in WRANGLER_SHIM.split("resp.").skip(1) {
            let name: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.starts_with("cloudflare_") && !read.contains(&name) {
                read.push(name);
            }
        }
        assert!(
            read.contains(&"cloudflare_api_token".to_string())
                && read.contains(&"cloudflare_account_id".to_string()),
            "{read:?}"
        );

        let db = mem_db().await;
        let (dir, _fake) = link_cloudflare(&db, "p1", true, true).await;
        let v = round_trip_raw(
            db.clone(),
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["whoami"]"#, ""),
        )
        .await;
        assert_eq!(v["decision"], "allow", "{v}");
        for f in required
            .iter()
            .copied()
            .chain(read.iter().map(String::as_str))
        {
            assert!(
                v.get(f)
                    .and_then(|x| x.as_str())
                    .is_some_and(|s| !s.is_empty()),
                "broker response lacks `{f}`: {v}"
            );
        }

        // Request side: the names `shim.mjs` assigns (`req.<name> =`) in its wrangler block.
        let block = &SHIM[SHIM
            .find("DEVDY_CLOUDFLARE_ACCOUNT")
            .expect("wrangler block in shim.mjs")..];
        let block = &block[..block.find("if (tool === ").unwrap_or(block.len())];
        let mut sent: Vec<String> = Vec::new();
        for part in block.split("req.").skip(1) {
            let name: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !sent.contains(&name) {
                sent.push(name);
            }
        }
        sent.sort();
        assert_eq!(
            sent,
            [
                "cf_config_account_id",
                "cf_env_file_error",
                "cloudflare_account"
            ],
            "shim request fields"
        );
        let req: BrokerRequest = serde_json::from_str(
            r#"{"project_id":"p1","tool":"wrangler","argv":[],"cloudflare_account":"CF","cf_config_account_id":"cf-9","cf_env_file_error":true}"#,
        )
        .unwrap();
        assert_eq!(req.cloudflare_account.as_deref(), Some("CF"));
        assert_eq!(req.cf_config_account_id.as_deref(), Some("cf-9"));
        assert_eq!(req.cf_env_file_error, Some(true));
        // …and the broker acts on them.
        let v = round_trip_raw(
            db,
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["whoami"]"#, r#","cf_env_file_error":true"#),
        )
        .await;
        assert_eq!(v["decision"], "deny");
        assert!(
            v["reason"]
                .as_str()
                .unwrap_or("")
                .contains("cloudflare_env_file_unreadable"),
            "{v}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Secrets in a wrangler argv (`--var K:V`, a KV value, a D1 command) never
    /// reach the approval surfaces: the modal event, its Remote copy (the wire
    /// `StreamPayload` a paired Controller receives) and the audit log. Runs the
    /// real broker; the approver renders exactly what `ModalApprover` would.
    #[tokio::test]
    async fn wrangler_secrets_never_reach_prompt_remote_or_audit() {
        /// Approves, recording the modal event and the Remote wire payload.
        struct RenderingApprover(std::sync::Mutex<Vec<String>>);
        #[async_trait]
        impl Approver for RenderingApprover {
            async fn approve(&self, req: &BrokerRequest, reason: &str) -> bool {
                let prompt = approver::command_prompt(req, reason);
                let evt = approver::permission_event("run-1", "req-1", req, prompt, None);
                let remote =
                    crate::remote::forwarder::to_payload(approver::remote_prompt_event(&evt));
                let mut seen = self.0.lock().unwrap();
                seen.push(format!("reason={reason}"));
                seen.push(serde_json::to_string(&evt).unwrap());
                seen.push(serde_json::to_string(&remote).unwrap());
                true
            }
        }

        let run_id = uuid::Uuid::new_v4().to_string();
        let extra = format!(r#","run_id":"{run_id}""#);
        const SECRET: &str = "supersecret";
        let db = mem_db().await;
        let (dir, _fake) = link_cloudflare(&db, "p1", true, true).await;
        for argv in [
            serde_json::json!(["deploy", "--var", format!("K:{SECRET}")]),
            serde_json::json!(["deploy", format!("--var=K:{SECRET}")]),
            serde_json::json!(["kv", "key", "put", "k", SECRET, "--remote"]),
            serde_json::json!([
                "d1",
                "execute",
                "DB",
                "--remote",
                "--command",
                format!("INSERT INTO t VALUES ('{SECRET}')")
            ]),
        ] {
            let ap = Arc::new(RenderingApprover(Default::default()));
            let req = wrangler_req("p1", &argv.to_string(), &extra);
            let v = round_trip_raw(db.clone(), ap.clone(), &req).await;
            assert_eq!(v["decision"], "allow", "{argv}: {v}");
            let seen = ap.0.lock().unwrap().join("\n");
            assert!(
                !seen.is_empty(),
                "{argv}: must be an Ask that reaches the approver"
            );
            assert!(
                seen.contains("***"),
                "{argv}: redaction marker expected: {seen}"
            );
            assert!(
                !seen.contains(SECRET),
                "{argv}: secret in prompt / Remote payload: {seen}"
            );
            assert!(
                !v["reason"].as_str().unwrap_or("").contains(SECRET),
                "{argv}: secret in reason: {v}"
            );
        }
        let lines = audit::test_sink::lines_of(&run_id);
        let audit = lines.join("\n");
        assert_eq!(lines.len(), 4, "one audit line per request: {audit}");
        assert!(
            lines
                .iter()
                .all(|l| l.contains("tool=wrangler") && l.contains("***")),
            "{audit}"
        );
        assert!(!audit.contains(SECRET), "secret in the audit log: {audit}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Re-login as another Cloudflare user who cannot see the pinned account:
    /// the pin is cleared and the broker denies `cloudflare_account_unvalidated`
    /// instead of treating the account as validated.
    #[tokio::test]
    async fn relogin_as_another_user_makes_the_broker_deny() {
        let db = mem_db().await;
        let root = test_cloudflare_root();
        let (dir, fake) = link_cloudflare(&db, "p1", true, true).await;
        let id = dir.file_name().unwrap().to_str().unwrap().to_string();
        let resp = round_trip(
            db.clone(),
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["whoami"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "allow", "pinned cf-1 before");
        *fake.whoami.lock().unwrap() =
            r#"{"loggedIn":true,"email":"b@example.com","accounts":[{"id":"cf-y","name":"Y"}]}"#
                .into();
        let acc = crate::commands::cloudflare_accounts::cloudflare_login_inner(
            &db,
            &root,
            &id,
            "read",
            fake.as_ref(),
        )
        .await
        .unwrap();
        assert_eq!(acc.cf_account_id, None);
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(true)),
            &wrangler_req("p1", r#"["whoami"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp
            .reason
            .unwrap_or_default()
            .starts_with(token::CLOUDFLARE_ACCOUNT_UNVALIDATED));
        assert!(resp.cloudflare_api_token.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Invariant 8: a project without a Cloudflare account still runs local
    /// commands (sentinel) but a credential command is denied before asking.
    #[tokio::test]
    async fn wrangler_project_without_account() {
        let db = mem_db().await;
        test_cloudflare_root();
        sqlx::query("INSERT INTO projects (id) VALUES ('p1')")
            .execute(&db)
            .await
            .unwrap();
        let resp = round_trip(
            db.clone(),
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["dev","--local"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_paths(&resp);
        assert!(resp.cloudflare_api_token.is_none());
        // Ask + None keeps its Ask.
        let approver = Arc::new(RecordingApprover::default());
        let resp = round_trip(
            db.clone(),
            approver.clone(),
            &wrangler_req("p1", r#"["tunnel","quick-start"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        assert_eq!(approver.0.lock().unwrap().len(), 1, "still asked");
        for argv in [r#"["whoami"]"#, r#"["deploy"]"#] {
            let approver = Arc::new(RecordingApprover::default());
            let resp =
                round_trip(db.clone(), approver.clone(), &wrangler_req("p1", argv, "")).await;
            assert_eq!(resp.decision, "deny", "{argv}");
            assert!(resp
                .reason
                .unwrap()
                .starts_with(token::NO_CLOUDFLARE_ACCOUNT));
            assert!(
                approver.0.lock().unwrap().is_empty(),
                "denied before asking"
            );
        }
    }

    #[tokio::test]
    async fn wrangler_unvalidated_and_signed_out_are_denied_before_asking() {
        let db = mem_db().await;
        let (dir, fake) = link_cloudflare(&db, "p1", true, false).await;
        let approver = Arc::new(RecordingApprover::default());
        let resp = round_trip(
            db.clone(),
            approver.clone(),
            &wrangler_req("p1", r#"["deploy"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp
            .reason
            .unwrap()
            .starts_with(token::CLOUDFLARE_ACCOUNT_UNVALIDATED));
        assert!(approver.0.lock().unwrap().is_empty());

        let db = mem_db().await;
        let (dir2, fake2) = link_cloudflare(&db, "p2", false, true).await;
        let resp = round_trip(
            db,
            approver.clone(),
            &wrangler_req("p2", r#"["deploy"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp
            .reason
            .unwrap()
            .starts_with(token::CLOUDFLARE_LOGIN_REQUIRED));
        assert!(approver.0.lock().unwrap().is_empty());
        assert_eq!(
            fake.auth_calls() + fake2.auth_calls(),
            0,
            "local check only"
        );
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }

    /// Invariant 8: an unsupported wrangler denies EVERY command.
    #[tokio::test]
    async fn wrangler_unsupported_version_denies_everything() {
        let db = mem_db().await;
        let (dir, fake) = link_cloudflare(&db, "p-unsupported", true, true).await;
        unsupported_wrangler_projects()
            .lock()
            .unwrap()
            .insert("p-unsupported".into());
        for argv in [r#"["types"]"#, r#"["whoami"]"#, r#"["--version"]"#] {
            let resp = round_trip(
                db.clone(),
                Arc::new(FixedApprover(true)),
                &wrangler_req("p-unsupported", argv, ""),
            )
            .await;
            assert_eq!(resp.decision, "deny", "{argv}");
            assert!(resp
                .reason
                .unwrap()
                .starts_with(token::CLOUDFLARE_WRANGLER_UNSUPPORTED));
            assert!(resp.wrangler_node.is_none());
        }
        assert_eq!(fake.auth_calls(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn wrangler_env_file_error_is_denied() {
        let db = mem_db().await;
        let (dir, fake) = link_cloudflare(&db, "p1", true, true).await;
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(true)),
            &wrangler_req("p1", r#"["types"]"#, r#","cf_env_file_error":true"#),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp
            .reason
            .unwrap()
            .starts_with(token::CLOUDFLARE_ENV_FILE_UNREADABLE));
        assert_eq!(fake.auth_calls(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A wrangler config naming another Cloudflare account turns an Allow into
    /// an Ask carrying a warning; the linked account's own id stays Allow.
    #[tokio::test]
    async fn wrangler_config_account_guard() {
        let db = mem_db().await;
        let (dir, _fake) = link_cloudflare(&db, "p1", true, true).await;
        let approver = Arc::new(RecordingApprover::default());
        let resp = round_trip(
            db.clone(),
            approver.clone(),
            &wrangler_req(
                "p1",
                r#"["whoami"]"#,
                r#","cf_config_account_id":"cf-other""#,
            ),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        let reasons = approver.0.lock().unwrap().clone();
        assert_eq!(reasons.len(), 1);
        // Not an account id shape: never echoed.
        assert!(
            reasons[0].contains("(invalid account_id)") && reasons[0].contains("warning"),
            "{reasons:?}"
        );
        assert!(!reasons[0].contains("cf-other"), "{reasons:?}");
        let resp = round_trip(
            db.clone(),
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["whoami"]"#, r#","cf_config_account_id":"CF-1""#),
        )
        .await;
        assert_eq!(resp.decision, "allow");
        // A rejected guard Ask hands out nothing.
        let resp = round_trip(
            db,
            Arc::new(FixedApprover(false)),
            &wrangler_req(
                "p1",
                r#"["whoami"]"#,
                r#","cf_config_account_id":"cf-other""#,
            ),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        assert!(resp.cloudflare_api_token.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The guard echoes a config `account_id` only in the 32-hex shape of a
    /// real one, and never shows an empty Cloudflare account name.
    #[test]
    fn account_guard_warning_shapes() {
        let meta = |name: Option<&str>| token::CloudflareRuntimeMetadata {
            account_id: "a1".into(),
            account_label: "CF".into(),
            cf_account_id: Some("0123456789abcdef0123456789abcdef".into()),
            cf_account_name: name.map(str::to_string),
        };
        let reason = |d: PolicyDecision| match d {
            PolicyDecision::Ask { reason } => reason,
            d => panic!("{d:?}"),
        };
        let real = "fedcba9876543210fedcba9876543210";
        let r = reason(cloudflare_account_guard(
            PolicyDecision::Allow,
            Some(real),
            &meta(Some("Main")),
        ));
        assert!(r.contains(real) && r.contains("\"CF\" (Main)"), "{r}");
        for bad in [
            "cf-other",
            "x; rm -rf /",
            "FEDCBA9876543210FEDCBA987654321",
            "<script>alert(1)</script>",
        ] {
            let r = reason(cloudflare_account_guard(
                PolicyDecision::Allow,
                Some(bad),
                &meta(Some("Main")),
            ));
            assert!(
                r.contains("(invalid account_id)") && !r.contains(bad),
                "{r}"
            );
        }
        // An empty stored name falls back to the id, never `""`.
        let r = reason(cloudflare_account_guard(
            PolicyDecision::Allow,
            Some(real),
            &meta(Some("")),
        ));
        assert!(
            r.contains("\"CF\" (0123456789abcdef0123456789abcdef)"),
            "{r}"
        );
        // Same account (any case): no warning.
        let same = cloudflare_account_guard(
            PolicyDecision::Allow,
            Some("0123456789ABCDEF0123456789ABCDEF"),
            &meta(None),
        );
        assert_eq!(same, PolicyDecision::Allow);
    }

    /// Invariant 7: a failed resolve is denied with a code only — no token, no
    /// wrangler output — and an unknown selector is refused before asking.
    #[tokio::test]
    async fn wrangler_resolve_errors_carry_codes_only() {
        let db = mem_db().await;
        let (dir, fake) = link_cloudflare(&db, "p1", true, true).await;
        // Expired + refresh rejected.
        write_state(
            &dir,
            "CF-OLD-TOKEN",
            chrono::Utc::now() - chrono::Duration::minutes(1),
            Some("CF-REFRESH"),
        );
        let resp = round_trip(
            db.clone(),
            Arc::new(DenyAllApprover),
            &wrangler_req("p1", r#"["whoami"]"#, ""),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        let reason = resp.reason.unwrap();
        assert!(
            reason.starts_with("cloudflare_token_refresh_failed"),
            "{reason}"
        );
        assert!(
            !reason.contains("CF-OLD-TOKEN")
                && !reason.contains("CF-REFRESH")
                && !reason.contains("Not logged in")
        );
        assert!(resp.cloudflare_api_token.is_none());
        assert_eq!(fake.auth_calls(), 1);
        // Unknown selector.
        let approver = Arc::new(RecordingApprover::default());
        let resp = round_trip(
            db,
            approver.clone(),
            &wrangler_req("p1", r#"["deploy"]"#, r#","cloudflare_account":"nobody""#),
        )
        .await;
        assert_eq!(resp.decision, "deny");
        let reason = resp.reason.unwrap();
        assert!(reason.starts_with(token::UNKNOWN_CLOUD_ACCOUNT), "{reason}");
        assert!(
            reason.contains("\"CF\" (Main)") && !reason.contains("me@example.com"),
            "{reason}"
        );
        assert!(approver.0.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    // ---- terraform with several AWS accounts (aws_multi) ----

    use super::aws_multi::test_clock::{
        advance_test_now, set_test_now, ClockReset, CLOCK_TEST_LOCK,
    };
    use crate::runs::{new_broker_runs, BrokerRunCtx, BrokerRunGuard, BrokerRuns};
    use serde_json::{json, Value};

    /// Like the real resolver: a run is live while registered in `runs`.
    struct LiveResolver {
        approver: Arc<dyn Approver>,
        runs: BrokerRuns,
    }

    #[async_trait]
    impl ApproverResolver for LiveResolver {
        async fn resolve(&self, run_id: Option<&str>) -> Option<Arc<dyn Approver>> {
            let live = self
                .runs
                .lock()
                .ok()?
                .get(run_id?)
                .is_some_and(|c| !c.mcp_only);
            live.then(|| self.approver.clone())
        }
        fn run_project(&self, run_id: &str) -> Option<String> {
            crate::runs::broker_live_project(&self.runs, run_id)
        }
        fn mcp_run(&self, run_id: &str) -> Option<(String, bool)> {
            crate::runs::broker_mcp_run(&self.runs, run_id)
        }
    }

    async fn start_test_broker(db: Db, resolver: Arc<dyn ApproverResolver>) -> BrokerHandle {
        start_broker(
            db,
            BrokerConfig {
                socket_label: uuid::Uuid::new_v4().to_string(),
                resolver,
                app: None,
            },
        )
        .await
        .unwrap()
    }

    /// One client connection that can send several request lines.
    struct Conn {
        lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
        w: tokio::net::unix::OwnedWriteHalf,
    }

    impl Conn {
        async fn open(path: &std::path::Path) -> Self {
            let (r, w) = UnixStream::connect(path).await.unwrap().into_split();
            Conn {
                lines: BufReader::new(r).lines(),
                w,
            }
        }
        async fn send(&mut self, v: Value) -> Value {
            let mut line = v.to_string();
            line.push('\n');
            self.w.write_all(line.as_bytes()).await.unwrap();
            self.w.flush().await.unwrap();
            serde_json::from_str(&self.lines.next_line().await.unwrap().unwrap()).unwrap()
        }
    }

    /// A project with two profile-based AWS accounts whose creds are seeded in
    /// the broker cache, a live run of it, and a broker.
    struct MultiEnv {
        db: Db,
        runs: BrokerRuns,
        guard: Option<BrokerRunGuard>,
        run_id: String,
        approver: Arc<RecordingApprover>,
        handle: BrokerHandle,
        tag: String,
        ids: [String; 2],
        profiles: [String; 2],
        secrets: [String; 2],
    }

    async fn multi_env_with(approver: Arc<RecordingApprover>) -> MultiEnv {
        let db = mem_db().await;
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let ids = [format!("m-{tag}"), format!("l-{tag}")];
        let profiles = [format!("devdy-test-{tag}-m"), format!("devdy-test-{tag}-l")];
        let secrets = [format!("SECRET-A-{tag}"), format!("SECRET-B-{tag}")];
        let exp = chrono::Utc::now().timestamp() + 3600;
        for (i, (label, acct)) in [("mgmt", "111111111111"), ("log", "222222222222")]
            .into_iter()
            .enumerate()
        {
            sqlx::query("INSERT INTO aws_accounts (id, label, auth_method, account_id, region, profile_name) VALUES (?, ?, 'profile', ?, 'ap-northeast-1', ?)")
                .bind(&ids[i])
                .bind(label)
                .bind(acct)
                .bind(&profiles[i])
                .execute(&db)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO project_aws_accounts (project_id, account_id) VALUES ('p1', ?)",
            )
            .bind(&ids[i])
            .execute(&db)
            .await
            .unwrap();
            token::test_aws::seed_aws_cache(
                &profiles[i],
                &format!("AKIA{i}{tag}"),
                &secrets[i],
                &format!("TOKEN-{i}-{tag}"),
                exp,
            );
        }
        sqlx::query("INSERT INTO projects (id, aws_account_id) VALUES ('p1', ?)")
            .bind(&ids[0])
            .execute(&db)
            .await
            .unwrap();
        let runs = new_broker_runs();
        let run_id = format!("run-{tag}");
        let guard = BrokerRunGuard::register(
            runs.clone(),
            run_id.clone(),
            BrokerRunCtx {
                cwd: None,
                project_id: Some("p1".into()),
                mcp_only: false,
                reg_id: 0,
            },
        );
        let resolver: Arc<dyn ApproverResolver> = Arc::new(LiveResolver {
            approver: approver.clone(),
            runs: runs.clone(),
        });
        let handle = start_test_broker(db.clone(), resolver).await;
        MultiEnv {
            db,
            runs,
            guard: Some(guard),
            run_id,
            approver,
            handle,
            tag,
            ids,
            profiles,
            secrets,
        }
    }

    async fn multi_env() -> MultiEnv {
        multi_env_with(Arc::new(RecordingApprover::default())).await
    }

    impl MultiEnv {
        fn tf(&self, argv: &[&str], extra: Value) -> Value {
            let mut v = json!({
                "project_id": "p1", "tool": "terraform", "argv": argv, "run_id": self.run_id,
                "aws_multi": true, "aws_accounts": ["mgmt", "log"],
                "aws_profile_aliases": [{"profile": "chemico-log-admin", "account": "log"}],
            });
            for (k, val) in extra.as_object().unwrap() {
                v[k] = val.clone();
            }
            v
        }
        /// Open a connection, get a multi grant, keep the connection open.
        async fn grant(&self) -> (Conn, String) {
            let mut c = Conn::open(&self.handle.path).await;
            let r = c.send(self.tf(&["plan"], json!({}))).await;
            assert_eq!(r["decision"], "allow", "{r}");
            let g = r["aws_multi"]["grant"].as_str().unwrap().to_string();
            (c, g)
        }
        async fn cred(&self, grant: &str, index: usize) -> Value {
            Conn::open(&self.handle.path)
                .await
                .send(json!({"project_id": "p1", "tool": "aws_cred", "argv": [], "aws_grant": grant, "aws_account_index": index}))
                .await
        }
        fn grants_of_run(&self) -> usize {
            aws_multi::aws_grants()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter(|g| g.run_id == self.run_id)
                .count()
        }
    }

    fn is_session_deny(v: &Value, what: &str) -> bool {
        v["decision"] == "deny"
            && v["reason"]
                .as_str()
                .is_some_and(|r| r.starts_with(aws_multi::AWS_MULTI_SESSION) && r.contains(what))
    }

    #[tokio::test]
    async fn multi_resolves_accounts_and_names() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (_c, _g) = env.grant().await;
        let mut c = Conn::open(&env.handle.path).await;
        let r = c.send(env.tf(&["plan"], json!({}))).await;
        let m = &r["aws_multi"];
        assert_eq!(m["default_index"], 0);
        assert_eq!(m["sandbox_region"], "ap-northeast-1");
        assert_eq!(m["accounts"][0]["label"], "mgmt");
        assert_eq!(m["accounts"][1]["account_id"], "222222222222");
        let names: Vec<(String, u64)> = m["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["name"].as_str().unwrap().to_string(),
                    p["index"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(names[0], ("mgmt".to_string(), 0));
        assert!(names.contains(&("chemico-log-admin".to_string(), 1)));
        assert!(names.contains(&(env.profiles[1].clone(), 1)));
        let raw = r.to_string();
        for s in &env.secrets {
            assert!(
                !raw.contains(s.as_str()),
                "no secret in the terraform response"
            );
        }
        assert!(r.get("aws_access_key_id").is_none() && r.get("aws_secret_access_key").is_none());
        // `plan` stays Allow: nobody was asked.
        assert!(env.approver.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn multi_unknown_selector_denied_before_ask() {
        let env = multi_env().await;
        let mut c = Conn::open(&env.handle.path).await;
        for (extra, code) in [
            (
                json!({"aws_accounts": ["mgmt", "nobody"]}),
                token::UNKNOWN_CLOUD_ACCOUNT,
            ),
            (
                json!({"aws_account": "log"}),
                aws_multi::AWS_ACCOUNT_CONFLICT,
            ),
            (
                json!({"aws_profile_aliases": [{"profile": "default", "account": "log"}]}),
                aws_multi::AWS_INVALID_PROFILE_NAME,
            ),
            (
                json!({"aws_profile_aliases": [{"profile": "x", "account": "log"}, {"profile": "x", "account": "mgmt"}]}),
                aws_multi::AWS_PROFILE_CONFLICT,
            ),
        ] {
            let r = c.send(env.tf(&["apply"], extra)).await;
            assert_eq!(r["decision"], "deny", "{r}");
            assert!(r["reason"].as_str().unwrap().starts_with(code), "{r}");
        }
        assert!(
            env.approver.0.lock().unwrap().is_empty(),
            "the user must not be asked"
        );
    }

    #[tokio::test]
    async fn multi_invalid_region_denied() {
        let env = multi_env().await;
        sqlx::query("UPDATE aws_accounts SET region = ? WHERE id = ?")
            .bind("ap-1\ncredential_process = x")
            .bind(&env.ids[1])
            .execute(&env.db)
            .await
            .unwrap();
        let r = Conn::open(&env.handle.path)
            .await
            .send(env.tf(&["plan"], json!({})))
            .await;
        let reason = r["reason"].as_str().unwrap();
        assert!(
            reason.starts_with(aws_multi::AWS_INVALID_REGION) && reason.contains("\"log\""),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn multi_none_when_no_env_and_no_match() {
        let env = multi_env().await;
        let r = Conn::open(&env.handle.path)
            .await
            .send(json!({"project_id": "p1", "tool": "terraform", "argv": ["plan"], "run_id": env.run_id, "aws_multi": true, "aws_tf_profiles": ["nope"]}))
            .await;
        assert_eq!(r["decision"], "allow", "{r}");
        assert!(r.get("aws_multi").is_none());
        assert_eq!(r["aws_unmatched_profiles"], json!(["nope"]));
        // Old single-account format: the default account's creds.
        assert_eq!(r["aws_secret_access_key"], env.secrets[0].as_str());
    }

    #[tokio::test]
    async fn single_account_path_unchanged() {
        let env = multi_env().await;
        let r = Conn::open(&env.handle.path)
            .await
            .send(json!({"project_id": "p1", "tool": "terraform", "argv": ["plan"], "run_id": env.run_id}))
            .await;
        assert_eq!(r["decision"], "allow");
        assert_eq!(r["aws_secret_access_key"], env.secrets[0].as_str());
        assert_eq!(r["aws_region"], "ap-northeast-1");
        assert_eq!(r["aws_account_label"], "mgmt");
        for k in ["aws_multi", "aws_unmatched_profiles", "aws_expiration"] {
            assert!(r.get(k).is_none(), "{k}");
        }
    }

    #[tokio::test]
    async fn multi_ask_names_all_accounts_once() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let mut c = Conn::open(&env.handle.path).await;
        let r = c.send(env.tf(&["apply"], json!({}))).await;
        assert_eq!(r["decision"], "allow", "{r}");
        let reasons = env.approver.0.lock().unwrap().clone();
        assert_eq!(reasons.len(), 1);
        assert!(
            reasons[0].contains(
                "as AWS accounts \"mgmt\" (111111111111) [default], \"log\" (222222222222)"
            ),
            "{reasons:?}"
        );
        // Minting creds afterwards never asks again.
        let g = r["aws_multi"]["grant"].as_str().unwrap();
        assert_eq!(env.cred(g, 1).await["decision"], "allow");
        assert_eq!(env.approver.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn multi_requires_live_run() {
        let mut env = multi_env().await;
        // Another project's run, or no run at all → deny.
        let r = Conn::open(&env.handle.path)
            .await
            .send(env.tf(&["plan"], json!({"run_id": "nope"})))
            .await;
        assert!(is_session_deny(&r, "no live run"), "{r}");
        drop(env.guard.take());
        let r = Conn::open(&env.handle.path)
            .await
            .send(env.tf(&["plan"], json!({})))
            .await;
        assert!(is_session_deny(&r, "no live run"), "{r}");
        // A backend command registers its call id like a run (project matches).
        let _g = BrokerRunGuard::register(
            env.runs.clone(),
            "call-1".into(),
            BrokerRunCtx {
                cwd: None,
                project_id: Some("p1".into()),
                mcp_only: false,
                reg_id: 0,
            },
        );
        let _l = CLOCK_TEST_LOCK.lock().await;
        let r = Conn::open(&env.handle.path)
            .await
            .send(env.tf(&["plan"], json!({"run_id": "call-1"})))
            .await;
        assert_eq!(r["decision"], "allow", "{r}");
        let _g2 = BrokerRunGuard::register(
            env.runs.clone(),
            "other".into(),
            BrokerRunCtx {
                cwd: None,
                project_id: Some("p2".into()),
                mcp_only: false,
                reg_id: 0,
            },
        );
        let r = Conn::open(&env.handle.path)
            .await
            .send(env.tf(&["plan"], json!({"run_id": "other"})))
            .await;
        assert!(is_session_deny(&r, "no live run"), "{r}");
    }

    #[tokio::test]
    async fn multi_one_account_sso_expired_denies_all() {
        let env = multi_env().await;
        token::test_aws::force_error(&env.profiles[1], token::AWS_SSO_LOGIN_REQUIRED);
        let r = Conn::open(&env.handle.path)
            .await
            .send(env.tf(&["plan"], json!({})))
            .await;
        let reason = r["reason"].as_str().unwrap();
        assert!(
            reason.starts_with(token::AWS_SSO_LOGIN_REQUIRED) && reason.contains("\"log\""),
            "{reason}"
        );
        assert!(r.get("aws_multi").is_none());
        assert_eq!(env.grants_of_run(), 0);
    }

    #[tokio::test]
    async fn cred_on_second_connection_while_first_open() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (_c, g) = env.grant().await;
        for (i, secret) in env.secrets.iter().enumerate() {
            let r = env.cred(&g, i).await;
            assert_eq!(r["decision"], "allow", "{r}");
            assert_eq!(r["aws_secret_access_key"], secret.as_str());
            assert!(r["aws_access_key_id"].as_str().unwrap().starts_with("AKIA"));
            let exp = r["aws_expiration"].as_str().unwrap();
            assert!(chrono::DateTime::parse_from_rfc3339(exp).is_ok(), "{exp}");
        }
        assert!(env.approver.0.lock().unwrap().is_empty());
        let _ = &env.tag;
    }

    #[tokio::test]
    async fn cred_after_first_connection_closed_denied() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (c, g) = env.grant().await;
        drop(c);
        // The broker notices the EOF asynchronously.
        for _ in 0..50 {
            if env.grants_of_run() == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(env.grants_of_run(), 0);
        assert!(is_session_deny(&env.cred(&g, 0).await, "session ended"));
        assert!(is_session_deny(
            &env.cred("deadbeef", 0).await,
            "session ended"
        ));
    }

    #[tokio::test]
    async fn cred_wrong_project_or_index_denied() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (_c, g) = env.grant().await;
        let r = Conn::open(&env.handle.path)
            .await
            .send(json!({"project_id": "p2", "tool": "aws_cred", "argv": [], "aws_grant": g, "aws_account_index": 0}))
            .await;
        assert!(is_session_deny(&r, "another project"), "{r}");
        assert!(is_session_deny(&env.cred(&g, 2).await, "account index"));
        // Still usable afterwards.
        assert_eq!(env.cred(&g, 0).await["decision"], "allow");
    }

    #[tokio::test]
    async fn cred_account_disabled_midway_denied() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (_c, g) = env.grant().await;
        sqlx::query("DELETE FROM project_aws_accounts WHERE account_id = ?")
            .bind(&env.ids[1])
            .execute(&env.db)
            .await
            .unwrap();
        assert!(is_session_deny(&env.cred(&g, 1).await, "no longer enabled"));
        assert_eq!(env.cred(&g, 0).await["decision"], "allow");
    }

    #[tokio::test]
    async fn cred_allowed_within_grace_after_run_gone() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let _reset = ClockReset;
        let mut env = multi_env().await;
        let t0 = chrono::Utc::now().timestamp();
        set_test_now(t0);
        let (_c, g) = env.grant().await;
        drop(env.guard.take());
        // Marked at the drop, not lazily at the next aws_cred.
        let gone = aws_multi::aws_grants()
            .lock()
            .unwrap()
            .get(&g)
            .unwrap()
            .run_gone_at;
        assert_eq!(gone, Some(t0));
        set_test_now(t0 + 9 * 60);
        assert_eq!(env.cred(&g, 1).await["decision"], "allow");
    }

    #[tokio::test]
    async fn cred_first_call_long_after_run_gone_denied() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let _reset = ClockReset;
        let mut env = multi_env().await;
        let t0 = chrono::Utc::now().timestamp();
        set_test_now(t0);
        let (_c, g) = env.grant().await;
        drop(env.guard.take());
        set_test_now(t0 + 11 * 60);
        assert!(is_session_deny(&env.cred(&g, 0).await, "run ended"));
        // The grant is gone: the next call is denied as an ended session.
        assert!(aws_multi::aws_grants().lock().unwrap().get(&g).is_none());
        assert!(is_session_deny(&env.cred(&g, 0).await, "session ended"));
    }

    #[tokio::test]
    async fn cred_denied_after_grace_lazy_mark() {
        // The guard's Drop hook bypassed (run removed from the map directly):
        // the first aws_cred marks the run gone, the grace still applies.
        let _l = CLOCK_TEST_LOCK.lock().await;
        let _reset = ClockReset;
        let mut env = multi_env().await;
        let t0 = chrono::Utc::now().timestamp();
        set_test_now(t0);
        let (_c, g) = env.grant().await;
        env.runs.lock().unwrap().remove(&env.run_id);
        std::mem::forget(env.guard.take());
        assert_eq!(env.cred(&g, 0).await["decision"], "allow");
        set_test_now(t0 + 10 * 60 + 1);
        assert!(is_session_deny(&env.cred(&g, 0).await, "run ended"));
    }

    #[tokio::test]
    async fn gone_mark_is_permanent_after_resume() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let _reset = ClockReset;
        let mut env = multi_env().await;
        let t0 = chrono::Utc::now().timestamp();
        set_test_now(t0);
        let (_c1, old) = env.grant().await;
        drop(env.guard.take());
        // resume_run registers the same run id again.
        env.guard = Some(BrokerRunGuard::register(
            env.runs.clone(),
            env.run_id.clone(),
            BrokerRunCtx {
                cwd: None,
                project_id: Some("p1".into()),
                mcp_only: false,
                reg_id: 0,
            },
        ));
        set_test_now(t0 + 60);
        let (_c2, new) = env.grant().await;
        set_test_now(t0 + 11 * 60);
        assert!(is_session_deny(&env.cred(&old, 0).await, "run ended"));
        assert_eq!(env.cred(&new, 0).await["decision"], "allow");
    }

    #[tokio::test]
    async fn wall_clock_max_age_and_backwards_clock() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let _reset = ClockReset;
        let env = multi_env().await;
        let t0 = chrono::Utc::now().timestamp();
        set_test_now(t0);
        let (_c, g) = env.grant().await;
        // Run alive, 12 h + 1 s later → too old.
        advance_test_now(aws_multi::GRANT_MAX_AGE + 1);
        let r = env.cred(&g, 0).await;
        assert!(
            is_session_deny(&r, "too old")
                && r["reason"]
                    .as_str()
                    .unwrap()
                    .contains("run the terraform command again"),
            "{r}"
        );
        // A clock that went back before created_at (beyond the skew) → expired.
        set_test_now(t0);
        let (_c2, g2) = env.grant().await;
        set_test_now(t0 - 30);
        assert_eq!(
            env.cred(&g2, 0).await["decision"],
            "allow",
            "small NTP step is fine"
        );
        set_test_now(t0 - 61);
        assert!(is_session_deny(&env.cred(&g2, 0).await, "too old"));
    }

    #[tokio::test]
    async fn grant_mutex_not_held_across_resolve() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (_c1, g1) = env.grant().await;
        let (_c2, g2) = env.grant().await;
        let gate = aws_multi::test_hooks::gate(&env.ids[0]);
        let path = env.handle.path.clone();
        let g1c = g1.clone();
        let stuck = tokio::spawn(async move {
            Conn::open(&path)
                .await
                .send(json!({"project_id": "p1", "tool": "aws_cred", "argv": [], "aws_grant": g1c, "aws_account_index": 0}))
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let other = tokio::time::timeout(std::time::Duration::from_secs(1), env.cred(&g2, 1))
            .await
            .expect("not blocked by the stuck request");
        assert_eq!(other["decision"], "allow");
        gate.notify_one();
        assert_eq!(stuck.await.unwrap()["decision"], "allow");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn drop_guard_concurrent_with_cred_no_deadlock() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (_c, g) = env.grant().await;
        let runs = env.runs.clone();
        let run_id = env.run_id.clone();
        let churn = tokio::task::spawn_blocking(move || {
            for _ in 0..1000 {
                let guard = BrokerRunGuard::register(
                    runs.clone(),
                    run_id.clone(),
                    BrokerRunCtx {
                        cwd: None,
                        project_id: Some("p1".into()),
                        mcp_only: false,
                        reg_id: 0,
                    },
                );
                drop(guard);
            }
        });
        let creds = async {
            for i in 0..200 {
                let r = env.cred(&g, i % 2).await;
                assert_eq!(r["decision"], "allow", "{r}");
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            creds.await;
            churn.await.unwrap();
        })
        .await
        .expect("no deadlock");
    }

    /// Signals `reached` when the prompt opens; approves once `go` is notified.
    struct GatedApprover {
        go: Arc<tokio::sync::Notify>,
        reached: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl Approver for GatedApprover {
        async fn approve(&self, _req: &BrokerRequest, _reason: &str) -> bool {
            self.reached.notify_one();
            self.go.notified().await;
            true
        }
    }

    #[tokio::test]
    async fn grant_not_orphaned_when_peer_closes_early() {
        async fn wait_grants(env: &MultiEnv, want: usize) -> bool {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while env.grants_of_run() != want {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .is_ok()
        }
        /// A broker whose approver waits for `go`; the request is sent and the
        /// prompt is open when this returns.
        async fn open_prompt(
            env: &MultiEnv,
        ) -> (BrokerHandle, UnixStream, Arc<tokio::sync::Notify>) {
            let (go, reached) = (
                Arc::new(tokio::sync::Notify::new()),
                Arc::new(tokio::sync::Notify::new()),
            );
            let approver = Arc::new(GatedApprover {
                go: go.clone(),
                reached: reached.clone(),
            });
            let resolver: Arc<dyn ApproverResolver> = Arc::new(LiveResolver {
                approver,
                runs: env.runs.clone(),
            });
            let handle = start_test_broker(env.db.clone(), resolver).await;
            let mut stream = UnixStream::connect(&handle.path).await.unwrap();
            let mut line = env.tf(&["apply"], json!({})).to_string();
            line.push('\n');
            stream.write_all(line.as_bytes()).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
                .await
                .expect("prompt reached");
            (handle, stream, go)
        }
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;

        // 1. The peer goes away while the prompt is open: the request is
        //    withdrawn and no grant is ever created.
        let (_h1, stream, go) = open_prompt(&env).await;
        drop(stream);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        go.notify_one();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(env.grants_of_run(), 0);

        // 2. The grant is created, then the peer closes without reading the
        //    reply: dropping the connection state revokes it.
        let (_h2, stream, go) = open_prompt(&env).await;
        go.notify_one();
        assert!(wait_grants(&env, 1).await, "the grant was created");
        drop(stream);
        assert!(
            wait_grants(&env, 0).await,
            "grant revoked after the peer closed"
        );
    }

    #[tokio::test]
    async fn multi_run_ended_during_prompt_denied_without_grant() {
        /// The run ends while the prompt is open; the user then approves.
        struct EndRunApprover {
            runs: BrokerRuns,
            run_id: String,
        }
        #[async_trait]
        impl Approver for EndRunApprover {
            async fn approve(&self, _req: &BrokerRequest, _reason: &str) -> bool {
                self.runs.lock().unwrap().remove(&self.run_id);
                true
            }
        }
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let approver = Arc::new(EndRunApprover {
            runs: env.runs.clone(),
            run_id: env.run_id.clone(),
        });
        let resolver: Arc<dyn ApproverResolver> = Arc::new(LiveResolver {
            approver,
            runs: env.runs.clone(),
        });
        let handle = start_test_broker(env.db.clone(), resolver).await;
        let mut c = Conn::open(&handle.path).await;
        let r = c.send(env.tf(&["apply"], json!({}))).await;
        assert!(is_session_deny(&r, "the run ended"), "{r}");
        assert!(r.get("aws_multi").is_none_or(|v| v.is_null()), "{r}");
        assert_eq!(env.grants_of_run(), 0);
    }

    #[tokio::test]
    async fn multi_audit_has_no_secret_or_grant() {
        let _l = CLOCK_TEST_LOCK.lock().await;
        let env = multi_env().await;
        let (_c, g) = env.grant().await;
        assert_eq!(env.cred(&g, 1).await["decision"], "allow");
        let lines = audit::test_sink::lines_of(&env.run_id);
        assert!(lines.iter().any(|l| l.contains("tool=terraform-aws argv=[grant mgmt(111111111111) log(222222222222)] decision=allow")), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.contains("tool=terraform-aws argv=[cred log] decision=allow")),
            "{lines:?}"
        );
        for l in &lines {
            assert!(!l.contains(&g), "grant id in audit: {l}");
            for s in &env.secrets {
                assert!(!l.contains(s.as_str()), "secret in audit: {l}");
            }
        }
    }

    /// The multi-account wire contract as the shim / helper spell it: every
    /// field they send or read must be a field the broker knows.
    #[tokio::test]
    async fn aws_multi_wire_matches_the_shim_field_names() {
        const SHIM: &str = include_str!("../../../../sidecar-proxy/shim.mjs");
        const HELPER: &str = include_str!("../../../../sidecar-proxy/devdy-aws-cred.mjs");
        const AWS_MULTI: &str = include_str!("../../../../sidecar-proxy/aws-multi.mjs");
        for f in [
            "aws_multi",
            "aws_accounts",
            "aws_profile_aliases",
            "aws_tf_profiles",
            "tf_aws_local_config",
            "tf_aws_local_config_hits",
            "aws_unmatched_profiles",
        ] {
            assert!(SHIM.contains(f), "shim.mjs does not use {f}");
        }
        for f in [
            "aws_grant",
            "aws_account_index",
            "aws_access_key_id",
            "aws_secret_access_key",
            "aws_session_token",
            "aws_expiration",
        ] {
            assert!(HELPER.contains(f), "devdy-aws-cred.mjs does not use {f}");
        }
        for f in [
            "grant",
            "default_index",
            "accounts",
            "profiles",
            "sandbox_region",
            "unmatched_profiles",
            "warnings",
        ] {
            assert!(
                SHIM.contains(f) || AWS_MULTI.contains(f),
                "the shim does not read aws_multi.{f}"
            );
        }
        // And the broker parses what the shim sends / emits what it reads.
        let req: BrokerRequest = serde_json::from_value(json!({
            "project_id": "p1", "tool": "terraform", "argv": [], "aws_multi": true, "aws_accounts": ["a"],
            "aws_profile_aliases": [{"profile": "x", "account": "a"}], "aws_tf_profiles": ["y"],
            "tf_aws_local_config": true, "tf_aws_local_config_hits": ["h"], "aws_grant": "g", "aws_account_index": 1,
        }))
        .unwrap();
        assert!(req.aws_multi && req.tf_aws_local_config && req.aws_account_index == Some(1));
        let resp = BrokerResponse {
            aws_multi: Some(aws_multi::AwsMultiResp {
                grant: "g".into(),
                default_index: 0,
                sandbox_region: Some("ap-northeast-1".into()),
                accounts: vec![],
                profiles: vec![],
                unmatched_profiles: vec![],
                warnings: vec![],
            }),
            aws_unmatched_profiles: Some(vec![]),
            aws_expiration: Some("e".into()),
            ..Default::default()
        };
        let v = serde_json::to_value(&resp).unwrap();
        for k in ["aws_multi", "aws_unmatched_profiles", "aws_expiration"] {
            assert!(v.get(k).is_some(), "{k}");
        }
        for k in [
            "grant",
            "default_index",
            "accounts",
            "profiles",
            "sandbox_region",
            "unmatched_profiles",
            "warnings",
        ] {
            assert!(v["aws_multi"].get(k).is_some(), "{k}");
        }
    }

    #[test]
    fn mark_run_gone_survives_poisoned_map() {
        // Other grant tests must not see the map poisoned meanwhile.
        let _l = CLOCK_TEST_LOCK.blocking_lock();
        let run = format!("poison-{}", uuid::Uuid::new_v4());
        let mut conn = aws_multi::ConnState::new();
        let g = aws_multi::register_grant(&mut conn, &run, "p1", vec!["a".into()]);
        let _ = std::thread::spawn(|| {
            let _m = aws_multi::aws_grants().lock().unwrap();
            panic!("poison the grant map");
        })
        .join();
        aws_multi::mark_run_gone(&run);
        let map = aws_multi::aws_grants()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(map.get(&g).unwrap().run_gone_at.is_some());
        drop(map);
        aws_multi::aws_grants().clear_poison();
    }

    // ---- prewarmed runs: MCP-only registration ----

    /// A broker with a live-run resolver, a project `p1` whose user MCP server
    /// carries a secret env value, and that run's id.
    async fn prewarm_env() -> (
        Db,
        BrokerRuns,
        Arc<RecordingApprover>,
        BrokerHandle,
        String,
        String,
    ) {
        crate::secrets::use_memory_store_for_tests();
        let db = mem_db().await;
        seed_two_github_accounts(&db).await;
        for sql in [
            "CREATE TABLE mcp_servers (id TEXT PRIMARY KEY, enabled INTEGER)",
            "CREATE TABLE project_mcp_servers (project_id TEXT, server_id TEXT)",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let server = format!("srv-{tag}");
        sqlx::query("INSERT INTO mcp_servers VALUES (?, 1)")
            .bind(&server)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO project_mcp_servers VALUES ('p1', ?)")
            .bind(&server)
            .execute(&db)
            .await
            .unwrap();
        let env = std::collections::HashMap::from([("API_KEY".to_string(), format!("sk-{tag}"))]);
        crate::secrets::set_mcp_secrets(&server, &env, &Default::default()).unwrap();
        let runs = new_broker_runs();
        let approver = Arc::new(RecordingApprover::default());
        let resolver: Arc<dyn ApproverResolver> = Arc::new(LiveResolver {
            approver: approver.clone(),
            runs: runs.clone(),
        });
        let handle = start_test_broker(db.clone(), resolver).await;
        (db, runs, approver, handle, format!("run-{tag}"), server)
    }

    fn ctx(mcp_only: bool) -> BrokerRunCtx {
        BrokerRunCtx {
            cwd: None,
            project_id: Some("p1".into()),
            mcp_only,
            reg_id: 0,
        }
    }

    /// Requests a process could send that are not MCP credentials.
    fn non_mcp_requests(run_id: &str) -> Vec<Value> {
        [
            json!({"tool": "gh", "argv": ["pr", "list"]}),
            json!({"tool": "gh", "argv": ["pr", "create", "--title", "x"]}),
            json!({"tool": "git", "argv": ["get"], "host": "github.com"}),
            json!({"tool": "aws", "argv": ["s3", "ls"]}),
            json!({"tool": "az", "argv": ["group", "list"]}),
            json!({"tool": "terraform", "argv": ["plan"]}),
            json!({"tool": radar::TOOL, "argv": []}),
        ]
        .into_iter()
        .map(|mut v| {
            v["project_id"] = json!("p1");
            v["run_id"] = json!(run_id);
            v
        })
        .collect()
    }

    #[tokio::test]
    async fn a_prewarmed_run_gets_mcp_credentials_and_nothing_else() {
        let (_db, runs, approver, handle, run_id, server) = prewarm_env().await;
        let mut guard = BrokerRunGuard::register(runs.clone(), run_id.clone(), ctx(true));
        let mut c = Conn::open(&handle.path).await;
        let mcp = json!({"project_id": "p1", "run_id": run_id, "tool": "mcp", "argv": [], "server": server});

        // Its MCP server's secret env is served, and the audit says in what
        // context (without the value).
        let r = c.send(mcp.clone()).await;
        assert_eq!(r["decision"], "allow", "{r}");
        let secret = r["env"]["API_KEY"].as_str().unwrap().to_string();
        assert!(secret.starts_with("sk-"));
        let lines = audit::test_sink::lines_of(&run_id);
        assert!(
            lines.iter().any(|l| l.contains("tool=mcp")
                && l.contains("decision=allow")
                && l.contains(mcp_creds::PREWARM_CONTEXT)),
            "{lines:?}"
        );
        assert!(lines.iter().all(|l| !l.contains(&secret)), "{lines:?}");
        // Google tokens go the same way: past the run check (here denied only
        // because the built-in server is off in this test DB).
        let r = c
            .send(json!({"project_id": "p1", "run_id": run_id, "tool": "google", "argv": []}))
            .await;
        let reason = r["reason"].as_str().unwrap_or_default();
        assert!(!reason.contains("no live run"), "{r}");
        assert!(reason.contains(mcp_creds::PREWARM_CONTEXT), "{r}");

        // Everything else is denied up front, without asking anyone.
        for req in non_mcp_requests(&run_id) {
            let r = c.send(req.clone()).await;
            assert_eq!(r["decision"], "deny", "{req} → {r}");
            assert_eq!(r["reason"], MCP_ONLY_DENY, "{req} → {r}");
        }
        assert!(approver.0.lock().unwrap().is_empty());
        assert!(audit::test_sink::lines_of(&run_id)
            .iter()
            .any(|l| l.contains("tool=gh") && l.contains(MCP_ONLY_DENY)),);

        // The borrowing resume makes it a full registration in place: the
        // MCP-only gate is gone (the requests reach the usual policy).
        guard.set_ctx(ctx(false));
        assert_eq!(c.send(mcp.clone()).await["decision"], "allow");
        for req in non_mcp_requests(&run_id) {
            let r = c.send(req.clone()).await;
            assert_ne!(r["reason"], MCP_ONLY_DENY, "{req} → {r}");
        }

        // Released: nothing is served any more.
        drop(guard);
        let r = c.send(mcp).await;
        assert_eq!(r["decision"], "deny", "{r}");
        assert!(r["env"].is_null());
        for req in non_mcp_requests(&run_id) {
            let r = c.send(req.clone()).await;
            assert_eq!(r["decision"], "deny", "{req} → {r}");
        }
    }

    #[tokio::test]
    async fn a_released_prewarm_never_deregisters_the_turn_after_it() {
        let (_db, runs, _approver, handle, run_id, server) = prewarm_env().await;
        let prewarm = BrokerRunGuard::register(runs.clone(), run_id.clone(), ctx(true));
        // The send started cold before the released process's drain let go.
        let turn = BrokerRunGuard::register(runs.clone(), run_id.clone(), ctx(false));
        drop(prewarm);
        assert_eq!(
            crate::runs::broker_live_project(&runs, &run_id).as_deref(),
            Some("p1")
        );
        let mcp = json!({"project_id": "p1", "run_id": run_id, "tool": "mcp", "argv": [], "server": server});
        assert_eq!(
            Conn::open(&handle.path).await.send(mcp).await["decision"],
            "allow"
        );
        drop(turn);
        assert!(runs.lock().unwrap().get(&run_id).is_none());
    }

    #[tokio::test]
    async fn a_released_prewarm_never_deregisters_the_next_prewarm() {
        let (_db, runs, _approver, handle, run_id, server) = prewarm_env().await;
        // Prewarm A, released: its drain still holds the guard for a moment.
        let a = BrokerRunGuard::register(runs.clone(), run_id.clone(), ctx(true));
        // Prewarm B of the same run (the user typed again) registers meanwhile.
        let mut b = BrokerRunGuard::register(runs.clone(), run_id.clone(), ctx(true));
        // A's drain lets go late: B's MCP-only registration stays.
        drop(a);
        assert_eq!(
            crate::runs::broker_mcp_run(&runs, &run_id),
            Some(("p1".to_string(), true))
        );
        let mcp = json!({"project_id": "p1", "run_id": run_id, "tool": "mcp", "argv": [], "server": server});
        let mut c = Conn::open(&handle.path).await;
        assert_eq!(c.send(mcp.clone()).await["decision"], "allow");
        // B is borrowed (upgraded in place, same registration) and ends.
        b.set_ctx(ctx(false));
        assert_eq!(
            crate::runs::broker_live_project(&runs, &run_id).as_deref(),
            Some("p1")
        );
        drop(b);
        assert!(runs.lock().unwrap().get(&run_id).is_none());
        assert_eq!(c.send(mcp).await["decision"], "deny");
    }

    #[test]
    fn a_guard_removes_only_its_own_registration() {
        let runs = new_broker_runs();
        // Full turns too: an older guard never removes a newer registration.
        let old = BrokerRunGuard::register(runs.clone(), "r".into(), ctx(false));
        let new = BrokerRunGuard::register(runs.clone(), "r".into(), ctx(false));
        drop(old);
        assert!(runs.lock().unwrap().contains_key("r"));
        drop(new);
        assert!(!runs.lock().unwrap().contains_key("r"));
    }

    #[test]
    fn an_mcp_only_run_is_not_live_for_anything_else() {
        let runs = new_broker_runs();
        let _g = BrokerRunGuard::register(runs.clone(), "r".into(), ctx(true));
        assert_eq!(crate::runs::broker_live_project(&runs, "r"), None);
        assert_eq!(
            crate::runs::broker_mcp_run(&runs, "r"),
            Some(("p1".to_string(), true))
        );
        assert_eq!(crate::runs::broker_mcp_run(&runs, "other"), None);
    }
}
