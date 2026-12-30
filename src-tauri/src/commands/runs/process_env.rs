//! Run process environment: model/engine resolution, shim PATH, MCP assembly, broker wiring,
//! warm-pool keys and per-CLI (git/aws/azure/cloudflare) config isolation.

use super::*;

/// Classify a model id to the engine that serves it, by family prefix.
///
/// Returns `None` for ids we don't recognize (a custom or newly-pinned alias)
/// so callers do NOT drop them — only a KNOWN cross-engine mismatch (a Claude id
/// handed to a Codex run, or vice versa) should be rejected.
pub(crate) fn engine_of_model(model: &str) -> Option<&'static str> {
    let m = model.trim().to_ascii_lowercase();
    if m.starts_with("claude-") || m.starts_with("claude[") || m == "claude" {
        Some("claude")
    } else if m.starts_with("gpt-") || m.starts_with("gpt[") || m == "gpt" {
        Some("codex")
    } else {
        None
    }
}

/// Resolve the model a run of `engine` should use. Single source of truth for
/// every spawn (start / resume / follow-up, desktop, remote, conductor):
///
/// 1. the run's `model_pin` — but only when it belongs to `engine` (an
///    unrecognized id is trusted and kept),
/// 2. else the Settings model for the engine (`claude_model` / `codex_model`),
/// 3. else `None` so the engine picks its own default.
///
/// A pin that doesn't match the run's engine (e.g. left from before a handoff)
/// is ignored rather than handed to the wrong CLI.
pub(crate) fn resolve_model_for_engine(
    engine: &str,
    model_pin: Option<String>,
    default_model: String,
) -> Option<String> {
    model_pin
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .filter(|s| match engine_of_model(s) {
            Some(e) => e == engine,
            None => true,
        })
        .or_else(|| {
            let d = default_model.trim().to_string();
            if d.is_empty() {
                None
            } else {
                Some(d)
            }
        })
}

pub(super) fn is_valid_permission_mode(mode: &str) -> bool {
    matches!(
        mode,
        "default" | "acceptEdits" | "bypassPermissions" | "plan" | "auto" | "dontAsk"
    )
}

/// Resolve the `sidecar-proxy/` directory holding brokered tool shims. Mirrors
/// `resolve_sidecar_script`: explicit `DEVDY_SHIM_DIR` env → bundled
/// `<resource_dir>/sidecar-proxy` → dev fallback `<crate>/../sidecar-proxy`.
pub(super) fn resolve_shim_dir(app: &AppHandle) -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    if let Ok(p) = std::env::var("DEVDY_SHIM_DIR") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Ok(p);
        }
    }
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|r| r.join("sidecar-proxy"))
        .filter(|p| p.exists());
    let dir = bundled.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sidecar-proxy")
    });
    if !dir.exists() {
        return Err(format!(
            "shim dir not found at {}. The sidecar-proxy/ resources are missing \
             from the app bundle; reinstall Devdy.",
            dir.display()
        ));
    }
    Ok(dir)
}

/// Prepend the shim dir to the command's PATH so brokered tools resolve to the
/// Devdy shims first. Must be called AFTER `augment_command_path` so the shim
/// dir ends up ABSOLUTELY first, ahead of the real binaries in the login PATH.
/// `DEVDY_SHIM_BIN_DIR` names that exact entry, so the Codex sidecar puts the
/// engine's own dirs right behind it (never ahead of a shim).
pub(super) fn prepend_shim_path(cmd: &mut Command, shim_dir: &Path) {
    // Read the PATH already set on the command (by augment_command_path); fall
    // back to the process PATH if it was somehow not set.
    let current = cmd
        .as_std()
        .get_envs()
        .find(|(k, _)| *k == std::ffi::OsStr::new("PATH"))
        .and_then(|(_, v)| v)
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
    let joined = if current.is_empty() {
        shim_dir.display().to_string()
    } else {
        format!("{}:{}", shim_dir.display(), current)
    };
    cmd.env("PATH", joined);
    cmd.env(SHIM_BIN_DIR_ENV, shim_dir.display().to_string());
}

/// Env var carrying the shim dir's exact `PATH` entry (see [`prepend_shim_path`]).
pub(super) const SHIM_BIN_DIR_ENV: &str = "DEVDY_SHIM_BIN_DIR";

/// The MCP map for a run on `engine` ("claude" | "codex"): the project's
/// enabled servers plus the built-ins — `devdy` and `google` unless switched off,
/// and the loopback `conductor` server for a conductor run. Credentials are left
/// to the broker (see `McpLaunch`), so the map is safe to put on a command line.
/// Returns the map (`Null` when empty) and the servers skipped for the engine.
#[allow(clippy::too_many_arguments)]
pub(super) async fn assemble_run_mcp(
    app: &AppHandle,
    db: &Db,
    engine: &str,
    node_bin: &str,
    project_id: &str,
    project_path: &str,
    run_id: &str,
    is_conductor: bool,
) -> Result<(serde_json::Value, Vec<String>), String> {
    use crate::commands::mcp;
    let launch = mcp::McpLaunch {
        node_bin: node_bin.to_string(),
        launcher: resolve_shim_dir(app)?.join("devdy-mcp-launch.mjs"),
        broker_sock: app
            .try_state::<BrokerHandle>()
            .ok_or_else(|| "credential broker not initialized".to_string())?
            .path
            .clone(),
        project_id: project_id.to_string(),
        run_id: run_id.to_string(),
        browser: crate::browser::endpoint_for_run(db, run_id).await,
        lazy_script: Some(crate::runs::sidecar::resolve_mcp_script(app, "lazy.mjs")),
    };
    let (map, skipped) = mcp::resolve_project_mcp_servers(db, project_id, engine, &launch).await;
    let map = if mcp::builtin_mcp_enabled(db, "devdy", project_id).await {
        // The run's ssh config + agent (written by `prepare_ssh_access` when the
        // project maps servers; `vps_run` reports a missing config itself).
        let ssh = app
            .path()
            .app_data_dir()
            .ok()
            .map(|dir| crate::runs::ssh_access::run_paths(&dir, run_id));
        mcp::with_builtin_devdy(
            map,
            &launch,
            &crate::runs::sidecar::resolve_mcp_sidecar_script(app),
            &crate::runs::sidecar::resolve_db_path(app),
            project_path,
            ssh.as_ref()
                .map(|(_, config, sock)| (config.as_path(), sock.as_path())),
        )
    } else {
        map
    };
    let map = mcp::with_builtin_google(
        db,
        map,
        &launch,
        &crate::runs::sidecar::resolve_mcp_script(app, "google.mjs"),
        project_id,
    )
    .await;
    let map = match (
        is_conductor,
        app.try_state::<crate::conductor::ConductorState>(),
    ) {
        (true, Some(cst)) if engine == "codex" => {
            crate::conductor::with_conductor_codex(map, &cst.base_url(), &launch)
        }
        (true, Some(cst)) => crate::conductor::with_conductor(map, &cst.base_url(), &launch),
        _ => map,
    };
    Ok((map, skipped))
}

/// Register this run with the app-wide singleton broker and wire the broker
/// socket + shim PATH into the sidecar command. Returns a `BrokerRunGuard` to
/// store in `RunHandles`; its Drop deregisters the run (the socket itself lives
/// for the whole app and is NOT torn down per run — that is the fix for the
/// per-run "broker unreachable" race).
///
/// Fail-closed: this NEVER sets `GH_TOKEN`/`GITLAB_TOKEN` or AWS secret values
/// on the sidecar env — credentials only ever reach the real child tool via
/// shim / credential_process.
pub(super) async fn wire_broker(
    app: &AppHandle,
    db: &Db,
    cmd: &mut Command,
    run_id: &str,
    project_id: &str,
    project_path: &str,
) -> Result<(BrokerRunGuard, Option<SshAccessGuard>), String> {
    // The singleton broker (and its socket) were started at app setup and live
    // in managed state. Read its stable socket path.
    let sock_path = app
        .try_state::<BrokerHandle>()
        .ok_or_else(|| "credential broker not initialized".to_string())?
        .path
        .clone();

    // Register the run as alive so its `Ask` modal can be routed. The guard
    // deregisters on Drop when the run's `RunHandles` is dropped.
    let runs = app.state::<BrokerRuns>().inner().clone();
    let guard = BrokerRunGuard::register(
        runs,
        run_id.to_string(),
        BrokerRunCtx {
            cwd: Some(project_path.to_string()),
            project_id: Some(project_id.to_string()),
            mcp_only: false,
            reg_id: 0,
        },
    );
    wire_broker_env(app, db, cmd, &sock_path, run_id, project_id, project_path).await?;

    // ssh-transparent-connect: wire per-run transparent SSH for this project's
    // mapped VPS servers. No mapping → Ok(None) (no env set, no agent — AC-305).
    // The shim dir is already on PATH (prepend_shim_path above), so the ssh/scp
    // shims resolve; prepare_ssh_access only adds DEVDY_SSH_CONFIG + SSH_AUTH_SOCK.
    // Fail-soft: a genuine setup error degrades to no-ssh rather than aborting.
    let ssh_access = match ssh_access::prepare_ssh_access(app, db, cmd, run_id, project_id).await {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("devdy: transparent ssh setup failed (run continues without it): {e}");
            None
        }
    };

    Ok((guard, ssh_access))
}

/// The env half of [`wire_broker`]: shims, broker socket, git / commit identity,
/// AWS / Azure / gh / glab isolation. No side effect beyond the env (and the
/// shared sandbox dirs), so it also feeds [`broker_env_fingerprint`].
pub(super) async fn wire_broker_env(
    app: &AppHandle,
    db: &Db,
    cmd: &mut Command,
    sock_path: &Path,
    run_id: &str,
    project_id: &str,
    project_path: &str,
) -> Result<(), String> {
    let shim_dir = resolve_shim_dir(app)?;
    let sandboxes = CliSandboxes::resolve(app);
    apply_run_env(
        cmd,
        &ProcessEnv {
            shim_dir: &shim_dir,
            sock_path,
            project_id,
            run_id,
            sandboxes: &sandboxes,
        },
        project_path,
    );

    // GĐ4: the commit identity from the linked account.
    wire_commit_identity(cmd, db, project_id).await;

    // AWS: write a minimal per-run config; the `aws` CLI itself is broker-gated by
    // the PATH shim, which injects broker-minted credentials.
    wire_aws_config(app, db, cmd, project_id).await;
    Ok(())
}

/// Resolved inputs for the env of a project-scoped process (a run's sidecar,
/// a setup command, a git hook), so the wiring itself is a pure function.
pub(crate) struct ProcessEnv<'a> {
    pub shim_dir: &'a Path,
    pub sock_path: &'a Path,
    pub project_id: &'a str,
    /// The run id, or a backend command's call id (the broker audits it).
    pub run_id: &'a str,
    pub sandboxes: &'a CliSandboxes,
}

/// Empty config dirs a process gets in place of the user's own CLI logins.
pub(crate) struct CliSandboxes {
    pub azure_empty_dir: PathBuf,
    pub cli_sandbox_root: PathBuf,
}

impl CliSandboxes {
    pub(super) fn resolve(app: &AppHandle) -> Self {
        let app_data_dir = app.path().app_data_dir().ok();
        CliSandboxes {
            // Never leave AZURE_CONFIG_DIR unset (that means `~/.azure`), even
            // if the app data dir cannot be resolved.
            azure_empty_dir: match &app_data_dir {
                Some(d) => crate::azure_sandbox::empty_azure_dir(d),
                None => std::env::temp_dir().join("devdy-azure-empty"),
            },
            cli_sandbox_root: match &app_data_dir {
                Some(d) => d.join("cli-sandbox"),
                None => std::env::temp_dir().join("devdy-cli-sandbox"),
            },
        }
    }
}

/// The shared part of [`apply_run_env`] / [`apply_backend_env`]: shims first on
/// PATH, broker socket, fail-closed git config, and the Azure / Cloudflare /
/// gh / glab isolation.
pub(super) fn apply_process_env(cmd: &mut Command, e: &ProcessEnv) {
    // Shim dir goes FIRST on PATH (after augment_command_path has run).
    prepend_shim_path(cmd, e.shim_dir);
    cmd.env("DEVDY_BROKER_SOCK", e.sock_path);
    cmd.env("DEVDY_PROJECT_ID", e.project_id);
    // GĐ7: the shim echoes this back so the broker can route `Ask` to this run.
    cmd.env("DEVDY_RUN_ID", e.run_id);

    // GĐ4: route `git` HTTPS auth through the Devdy credential helper (per-run,
    // never touching global git config).
    wire_git_config(cmd, e.shim_dir);

    // Azure: never let a bare `az`/SDK see `~/.azure` or an inherited
    // credential env; the `az` / `terraform` shims hand the linked account's
    // config dir to their child per call.
    wire_azure_config(cmd, &e.sandboxes.azure_empty_dir);

    // Cloudflare: strip inherited wrangler / Cloudflare env and pin the
    // sentinel token, so a wrangler reached around the shim (`npx wrangler`)
    // never uses the user's global login.
    wire_cloudflare_config(cmd);

    // gh / glab: a real binary reached around the shim (e.g. a login shell that
    // reorders PATH) must not find the user's own login.
    wire_git_cli_config(cmd, &e.sandboxes.cli_sandbox_root);
}

/// The sync env of a run's sidecar (the DB-backed commit identity and AWS
/// config are added by [`wire_broker_env`]).
pub(super) fn apply_run_env(cmd: &mut Command, e: &ProcessEnv, project_path: &str) {
    apply_process_env(cmd, e);
    // Fallback working directory for the sidecar: if `process.cwd()` throws
    // (e.g. EPERM on macOS when the project folder is TCC-protected / on a
    // network volume / was deleted), the sidecar reports the error and uses
    // this path instead of crashing at startup.
    cmd.env("DEVDY_PROJECT_PATH", project_path);
}

/// The sync env of a backend command (setup command, git hook): the same
/// isolation as a run (the commit identity and AWS config are added by
/// [`wire_backend_command`]).
pub(super) fn apply_backend_env(cmd: &mut Command, e: &ProcessEnv) {
    augment_command_path(cmd);
    apply_process_env(cmd, e);
}

/// The env a run's sidecar gets from [`wire_broker_env`] (plus the PATH and MCP
/// timeout every run gets), as one comparable string: a warm process is only
/// reused while it would be wired the same way (commit identity, AWS account…).
pub(super) async fn broker_env_fingerprint(
    app: &AppHandle,
    db: &Db,
    run_id: &str,
    project_id: &str,
    project_path: &str,
) -> Result<String, String> {
    let sock_path = app
        .try_state::<BrokerHandle>()
        .ok_or_else(|| "credential broker not initialized".to_string())?
        .path
        .clone();
    let mut cmd = Command::new("devdy-warm-key");
    augment_command_path(&mut cmd);
    apply_mcp_tool_timeout(&mut cmd);
    wire_broker_env(
        app,
        db,
        &mut cmd,
        &sock_path,
        run_id,
        project_id,
        project_path,
    )
    .await?;
    Ok(env_fingerprint(&cmd))
}

/// A command's env overrides, sorted, one `KEY=value` (or `KEY` for a removal)
/// per line.
pub(super) fn env_fingerprint(cmd: &Command) -> String {
    let mut vars: Vec<String> = cmd
        .as_std()
        .get_envs()
        .map(|(k, v)| match v {
            Some(v) => format!("{}={}", k.to_string_lossy(), v.to_string_lossy()),
            None => k.to_string_lossy().into_owned(),
        })
        .collect();
    vars.sort();
    vars.join("\n")
}

/// What a run's sidecar process is configured with, beyond its broker env: a
/// follow-up reuses a warm process (see `runs::warm`) only when every one of
/// these is unchanged. Built the same way on start and resume so the two compare.
pub(super) struct WarmInputs<'a> {
    pub(super) engine: &'a str,
    pub(super) model: Option<&'a str>,
    pub(super) permission_mode: &'a str,
    pub(super) claude_account: Option<&'a crate::commands::claude_accounts::ClaudeRuntimeAccount>,
    /// A Codex run's account (its CODEX_HOME holds the login and the thread).
    pub(super) codex_account: Option<&'a crate::commands::codex_accounts::CodexRuntimeAccount>,
    pub(super) run_cwd: &'a str,
    pub(super) node_bin: &'a str,
    pub(super) sidecar_script: &'a Path,
    /// The managed claude / codex binary (its path names the version).
    pub(super) engine_path: &'a str,
    pub(super) mcp: &'a serde_json::Value,
    /// Conductor framing / worker instruction.
    pub(super) framing: Option<&'a str>,
    /// Git account context (an appended system prompt / first-prompt prefix).
    pub(super) account_context: Option<&'a str>,
    pub(super) conductor: bool,
    pub(super) conductor_tools_allowed: bool,
    pub(super) strict_mcp: bool,
    /// The claude.ai connectors passed to a strict Claude run, with their
    /// levels and known tools (`claude_connectors::run_connectors`).
    pub(super) connectors: Option<&'a str>,
    pub(super) usage_capture_mode: &'a str,
}

pub(super) fn warm_key_of(
    i: &WarmInputs<'_>,
    broker_env: String,
    context: String,
) -> crate::runs::warm::WarmKey {
    crate::runs::warm::WarmKey::new()
        .with("engine", i.engine)
        .with_opt("model", i.model)
        .with("permission_mode", i.permission_mode)
        .with_opt("claude_account", i.claude_account.map(|a| a.id.as_str()))
        .with_opt(
            "claude_config_dir",
            i.claude_account.map(|a| a.config_dir.as_str()),
        )
        .with_opt("codex_account", i.codex_account.map(|a| a.id.as_str()))
        .with_opt(
            "codex_home",
            i.codex_account.and_then(|a| a.codex_home.to_str()),
        )
        .with("cwd", i.run_cwd)
        .with("node", i.node_bin)
        .with("sidecar", i.sidecar_script.to_string_lossy())
        .with(
            "node_flags",
            crate::runs::sidecar::sidecar_node_flags(i.engine).join(" "),
        )
        .with("engine_path", i.engine_path)
        .with("mcp", i.mcp.to_string())
        .with_opt("framing", i.framing)
        .with_opt("account_context", i.account_context)
        .with("conductor", i.conductor.to_string())
        .with(
            "conductor_tools_allowed",
            i.conductor_tools_allowed.to_string(),
        )
        .with("strict_mcp", i.strict_mcp.to_string())
        .with_opt("connectors", i.connectors)
        .with("usage_capture_mode", i.usage_capture_mode)
        .with("broker_env", broker_env)
        .with("context_files", context)
}

/// [`warm_key_of`] plus the parts read from outside: the broker env and the
/// rule / skill / settings files the engine loads at start. None when either
/// can't be read (the process is then simply never reused).
pub(super) async fn warm_key_for(
    app: &AppHandle,
    db: &Db,
    inputs: &WarmInputs<'_>,
    run_id: &str,
    project_id: &str,
) -> Option<crate::runs::warm::WarmKey> {
    let broker_env = broker_env_fingerprint(app, db, run_id, project_id, inputs.run_cwd)
        .await
        .ok()?;
    let mut homes: Vec<PathBuf> = Vec::new();
    // User / local-scope MCP servers live in `.claude.json`: next to `.claude`
    // for the global profile, inside the config dir for an account's.
    let mut claude_json: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        homes.push(home.join(".claude"));
        homes.push(home.join(".codex"));
        claude_json.push(home.join(".claude.json"));
    }
    if let Some(dir) = inputs.claude_account.map(|a| PathBuf::from(&a.config_dir)) {
        claude_json.push(dir.join(".claude.json"));
        homes.push(dir);
    }
    if let Some(account) = inputs.codex_account {
        homes.push(account.codex_home.clone());
    }
    let cwd = PathBuf::from(inputs.run_cwd);
    let context = tokio::task::spawn_blocking(move || {
        crate::runs::warm::context_fingerprint(&cwd, &homes, &claude_json)
    })
    .await
    .ok()?;
    Some(warm_key_of(inputs, broker_env, context))
}

/// A session whose worktree was deleted can't start or resume (its checkout and
/// uncommitted work are gone); refuse before the run is marked running.
pub(super) fn require_worktree(project_path: &str, run_cwd: &str) -> Result<(), String> {
    if run_cwd != project_path && !Path::new(run_cwd).is_dir() {
        return Err(format!(
            "worktree_gone: this session's worktree no longer exists ({run_cwd})"
        ));
    }
    Ok(())
}

/// Wire a backend command run on a project's behalf (worktree fetch / checkout /
/// commit / push, the worktree setup command) like a run: the Devdy credential
/// helper and shims, fail-closed git config, the project's commit identity — so
/// git authenticates as the project's linked account and never through the
/// user's own helpers. Keep the returned guard alive until the command has
/// finished; it registers `call_id` with the broker for auditing.
pub(crate) async fn wire_backend_command(
    app: &AppHandle,
    db: &Db,
    cmd: &mut Command,
    project_id: &str,
    call_id: &str,
    cwd: &str,
) -> Result<BackendCommandGuard, String> {
    // The shims (git credential helper, hooks) run on the managed node.
    let node = resolve_engine(Engine::Node)?;
    let sock_path = app
        .try_state::<BrokerHandle>()
        .ok_or_else(|| "credential broker not initialized".to_string())?
        .path
        .clone();
    let guard = BrokerRunGuard::register(
        app.state::<BrokerRuns>().inner().clone(),
        call_id.to_string(),
        BrokerRunCtx {
            cwd: Some(cwd.to_string()),
            project_id: Some(project_id.to_string()),
            mcp_only: false,
            reg_id: 0,
        },
    );
    let shim_dir = resolve_shim_dir(app)?;
    let sandboxes = CliSandboxes::resolve(app);
    // Same cloud / CLI isolation as a run: no inherited AWS / Azure /
    // Cloudflare / gh / glab credentials reach a setup command or a git hook.
    apply_backend_env(
        cmd,
        &ProcessEnv {
            shim_dir: &shim_dir,
            sock_path: &sock_path,
            project_id,
            run_id: call_id,
            sandboxes: &sandboxes,
        },
    );
    wire_commit_identity(cmd, db, project_id).await;
    wire_aws_config(app, db, cmd, project_id).await;
    apply_node_env(cmd, &node);
    Ok(BackendCommandGuard {
        _broker: guard,
        _node: node,
    })
}

/// Held until a [`wire_backend_command`] command has finished: its broker
/// registration and the node version its shims run on.
pub(crate) struct BackendCommandGuard {
    pub(super) _broker: BrokerRunGuard,
    pub(super) _node: EngineLease,
}

/// Configure `git` for this run via `GIT_CONFIG_COUNT` +
/// `GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n`: the Devdy credential helper and the
/// AI-trace hooks. This is per-run and NEVER touches `~/.gitconfig` or system
/// config.
///
/// The first `credential.helper=""` entry RESETS any inherited helper chain
/// (e.g. osxkeychain), so the run can only auth via Devdy → fail-closed to the
/// project's account. No token is ever set in the environment here.
///
/// The hooks are config-based (`hook.<name>.event` / `.command`, git ≥ 2.54), so
/// they run alongside the repo's own hooks rather than replacing them like
/// `core.hooksPath` would; an older git ignores the keys.
pub(super) fn wire_git_config(cmd: &mut Command, shim_dir: &Path) {
    let entries = git_config_entries(shim_dir);
    cmd.env("GIT_CONFIG_COUNT", entries.len().to_string());
    for (i, (key, value)) in entries.into_iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{i}"), key);
        cmd.env(format!("GIT_CONFIG_VALUE_{i}"), value);
    }
    // Fail-closed: when the Devdy helper returns no credential (project not
    // linked to an account), git must FAIL immediately rather than fall back to
    // an interactive username/password prompt (which would hang the sidecar).
    cmd.env("GIT_TERMINAL_PROMPT", "0");
}

pub(super) fn git_config_entries(shim_dir: &Path) -> Vec<(&'static str, std::ffi::OsString)> {
    // The helper path is absolute → independent of PATH resolution.
    let helper = shim_dir.join("git-credential-devdy").into_os_string();
    // A hook command runs through the shell with the hook's arguments appended;
    // the app bundle path may contain spaces.
    let hook = crate::commands::mcp::sh_quote(&shim_dir.join("devdy-git-hook").to_string_lossy());
    vec![
        // 0: reset the accumulated credential helper list (system/global).
        ("credential.helper", "".into()),
        // 1: the Devdy helper.
        ("credential.helper", helper),
        // 2: credentials keyed per host, not per repo path.
        ("credential.useHttpPath", "false".into()),
        // 3-6: strip AI traces from commit messages; refuse to push commits that
        // still carry one (see sidecar-proxy/devdy-git-hook.mjs).
        ("hook.devdy-ai-trace-msg.event", "commit-msg".into()),
        (
            "hook.devdy-ai-trace-msg.command",
            format!("{hook} commit-msg").into(),
        ),
        ("hook.devdy-ai-trace-push.event", "pre-push".into()),
        (
            "hook.devdy-ai-trace-push.command",
            format!("{hook} pre-push").into(),
        ),
    ]
}

pub(super) async fn wire_aws_config(app: &AppHandle, db: &Db, cmd: &mut Command, project_id: &str) {
    // Strip inherited AWS credentials from the sidecar parent. AWS SDKs prefer
    // env credentials over credential_process, so leaving these in place would
    // bypass the broker.
    for key in [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_PROFILE",
        "AWS_DEFAULT_PROFILE",
        "AWS_WEB_IDENTITY_TOKEN_FILE",
        "AWS_ROLE_ARN",
        "AWS_CONTAINER_CREDENTIALS_FULL_URI",
        "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
        "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    ] {
        cmd.env_remove(key);
    }
    if let Some(value) = std::env::var_os("AWS_CONFIG_FILE") {
        cmd.env("DEVDY_ORIGINAL_AWS_CONFIG_FILE", value);
    }
    if let Some(value) = std::env::var_os("AWS_SHARED_CREDENTIALS_FILE") {
        cmd.env("DEVDY_ORIGINAL_AWS_SHARED_CREDENTIALS_FILE", value);
    }
    cmd.env("AWS_EC2_METADATA_DISABLED", "true");

    let app_data_dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(_) => return,
    };

    // Read-only: the sandbox files are written when the project's AWS account is
    // configured (and backfilled at startup), never here. A project with no
    // linked account shares the static `_empty` sandbox.
    let meta = match crate::runs::broker::token::resolve_aws_runtime_metadata(db, project_id).await
    {
        Ok(Some(meta)) => Some(meta),
        _ => None,
    };

    let Some(meta) = meta else {
        let empty_dir = crate::aws_sandbox::empty_aws_dir(&app_data_dir);
        cmd.env("AWS_CONFIG_FILE", empty_dir.join("config"));
        cmd.env("AWS_SHARED_CREDENTIALS_FILE", empty_dir.join("credentials"));
        cmd.env("AWS_SDK_LOAD_CONFIG", "1");
        return;
    };

    cmd.env("AWS_REGION", &meta.region);
    cmd.env("AWS_DEFAULT_REGION", &meta.region);

    // The `aws` / `terraform` shims inject broker-minted credentials into the
    // real child. SDK credential_process cannot emit a profile name, so the per-project
    // sandbox only pins a region; AWS_PROFILE is never set on the sidecar parent.
    let project_dir = crate::aws_sandbox::project_aws_dir(&app_data_dir, project_id);
    cmd.env("AWS_CONFIG_FILE", project_dir.join("config"));
    cmd.env(
        "AWS_SHARED_CREDENTIALS_FILE",
        project_dir.join("credentials"),
    );
    cmd.env("AWS_SDK_LOAD_CONFIG", "1");
}

/// Strip inherited Azure / azurerm credential env from the sidecar and point
/// `AZURE_CONFIG_DIR` at the shared EMPTY sandbox, so nothing in the run
/// authenticates to Azure except through the broker-gated shims.
pub(super) fn wire_azure_config(cmd: &mut Command, empty_dir: &Path) {
    for key in crate::commands::azure_accounts::AZURE_CREDENTIAL_ENV {
        cmd.env_remove(key);
    }
    // Also any other inherited AZURE_*/ARM_* (az config overrides, azurerm
    // endpoint/environment overrides).
    for (key, _) in std::env::vars_os() {
        if key
            .to_str()
            .map(crate::commands::azure_accounts::is_azure_env)
            .unwrap_or(false)
        {
            cmd.env_remove(key);
        }
    }
    // Normally created at startup; recreate if something removed it.
    let _ = std::fs::create_dir_all(empty_dir);
    cmd.env("AZURE_CONFIG_DIR", empty_dir);
}

/// E2 (plan §4.1): apply [`cloudflare_env_ops`] to a run's sidecar / setup
/// command / git hook.
pub(super) fn wire_cloudflare_config(cmd: &mut Command) {
    let inherited: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .chain(
            cmd.as_std()
                .get_envs()
                .filter_map(|(k, _)| k.to_str().map(str::to_string)),
        )
        .collect();
    for op in cloudflare_env_ops(&inherited) {
        match op {
            crate::cloudflare::env::EnvOp::Remove(k) => {
                cmd.env_remove(k);
            }
            crate::cloudflare::env::EnvOp::Set(k, v) => {
                cmd.env(k, v);
            }
        }
    }
}

/// The pure half of [`wire_cloudflare_config`]: given the keys the command
/// would inherit (app env + overrides already set), the edits that strip every
/// Cloudflare / wrangler key of the bundled source and pin the safe values and
/// the sentinel `CLOUDFLARE_API_TOKEN`.
pub(super) fn cloudflare_env_ops(inherited: &[String]) -> Vec<crate::cloudflare::env::EnvOp> {
    crate::cloudflare::env::sidecar_env_ops(inherited.iter().map(String::as_str))
}

/// Token env vars gh / glab read on their own. The shims inject the
/// broker's token per call; an inherited one would bypass the broker.
pub(super) const GIT_CLI_TOKEN_ENV: &[&str] = &[
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "GITLAB_ACCESS_TOKEN",
    "GITLAB_PRIVATE_TOKEN",
    "OAUTH_TOKEN",
    "CI_JOB_TOKEN",
];

/// Strip inherited gh / glab tokens and point `GH_CONFIG_DIR`
/// / `GLAB_CONFIG_DIR` at empty sandboxes, so a real `gh` / `glab` that runs
/// without the shim (login shell, absolute path) is signed out instead of
/// using `~/.config/gh` / `~/.config/glab-cli`. Through the shim the child gets
/// `GH_TOKEN` / `GITLAB_TOKEN`, which needs no config.
pub(super) fn wire_git_cli_config(cmd: &mut Command, root: &Path) {
    for key in GIT_CLI_TOKEN_ENV {
        cmd.env_remove(key);
    }
    for (var, name) in [("GH_CONFIG_DIR", "gh"), ("GLAB_CONFIG_DIR", "glab")] {
        let dir = root.join(name);
        let _ = std::fs::create_dir_all(&dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        cmd.env(var, dir);
    }
}

/// Set `GIT_AUTHOR_*`/`GIT_COMMITTER_*` from the project's linked account so
/// commits carry the right identity. Only sets an env var when the corresponding
/// account field is present — never fabricates a name/email. Identity resolution
/// failures degrade silently (identity is not a secret and must not fail a run).
pub(super) async fn wire_commit_identity(cmd: &mut Command, db: &Db, project_id: &str) {
    let identity = crate::runs::broker::token::resolve_commit_identity(db, project_id).await;
    if let Some(name) = identity.name {
        cmd.env("GIT_AUTHOR_NAME", &name);
        cmd.env("GIT_COMMITTER_NAME", &name);
    }
    if let Some(email) = identity.email {
        cmd.env("GIT_AUTHOR_EMAIL", &email);
        cmd.env("GIT_COMMITTER_EMAIL", &email);
    }
}

#[cfg(test)]
mod model_resolution_tests {
    use super::{engine_of_model, resolve_model_for_engine};

    #[test]
    fn classifies_known_families() {
        assert_eq!(engine_of_model("claude-opus-4-8[1m]"), Some("claude"));
        assert_eq!(engine_of_model("claude-sonnet-4-6"), Some("claude"));
        assert_eq!(engine_of_model("gpt-5.5"), Some("codex"));
        assert_eq!(engine_of_model("gpt-5.3-codex"), Some("codex"));
        // Unrecognized ids are left unclassified so they are never dropped.
        assert_eq!(engine_of_model("o3-mini"), None);
        assert_eq!(engine_of_model(""), None);
    }

    #[test]
    fn pin_of_same_engine_wins() {
        let m = resolve_model_for_engine(
            "claude",
            Some("claude-opus-4-8[1m]".into()),
            "claude-sonnet-4-6".into(),
        );
        assert_eq!(m.as_deref(), Some("claude-opus-4-8[1m]"));
    }

    #[test]
    fn cross_engine_pin_falls_back_to_settings() {
        // A Claude pin left on a Codex run (e.g. after a handoff): ignore it and
        // use the Codex Settings model instead.
        let m = resolve_model_for_engine(
            "codex",
            Some("claude-opus-4-8[1m]".into()),
            "gpt-5.5".into(),
        );
        assert_eq!(m.as_deref(), Some("gpt-5.5"));
    }

    #[test]
    fn unknown_pin_is_trusted() {
        let m = resolve_model_for_engine("claude", Some("o3-custom".into()), "claude-x".into());
        assert_eq!(m.as_deref(), Some("o3-custom"));
    }

    #[test]
    fn no_pin_uses_settings() {
        let m = resolve_model_for_engine("claude", None, "claude-opus-4-8[1m]".into());
        assert_eq!(m.as_deref(), Some("claude-opus-4-8[1m]"));
    }

    #[test]
    fn empty_pin_and_empty_settings_is_none() {
        assert_eq!(
            resolve_model_for_engine("claude", Some("  ".into()), "".into()),
            None
        );
        assert_eq!(resolve_model_for_engine("codex", None, "   ".into()), None);
    }

    #[test]
    fn cross_engine_pin_with_empty_settings_is_none() {
        // Dropped pin + no Settings model => let the engine pick its own.
        let m = resolve_model_for_engine("codex", Some("claude-opus-4-8[1m]".into()), "".into());
        assert_eq!(m, None);
    }
}

#[cfg(test)]
mod warm_key_tests {
    use super::*;
    use crate::commands::claude_accounts::ClaudeRuntimeAccount;

    fn account(id: &str, dir: &str) -> ClaudeRuntimeAccount {
        ClaudeRuntimeAccount {
            id: id.into(),
            label: id.into(),
            config_dir: dir.into(),
        }
    }

    fn codex(id: &str, home: &str) -> crate::commands::codex_accounts::CodexRuntimeAccount {
        crate::commands::codex_accounts::CodexRuntimeAccount {
            id: id.into(),
            label: id.into(),
            codex_home: PathBuf::from(home),
            lease: None,
        }
    }

    /// One input changed at a time must change the key; an identical config
    /// (start vs resume built separately) must not.
    #[test]
    fn every_input_takes_part_in_the_reuse_decision() {
        let acct = account("a1", "/cfg/a1");
        let other_acct = account("a2", "/cfg/a2");
        let same_id_other_dir = account("a1", "/cfg/elsewhere");
        let cx = codex("c1", "/codex/c1");
        let other_cx = codex("c2", "/codex/c2");
        let same_id_other_home = codex("c1", "/codex/elsewhere");
        let mcp = serde_json::json!({ "devdy": { "command": "node" } });
        let other_mcp = serde_json::json!({ "devdy": { "command": "node" }, "x": {} });
        let script = PathBuf::from("/app/sidecar/index.mjs");
        let other_script = PathBuf::from("/app/sidecar-codex/index.mjs");
        let base = || WarmInputs {
            engine: "claude",
            model: Some("claude-opus"),
            permission_mode: "default",
            claude_account: Some(&acct),
            codex_account: Some(&cx),
            run_cwd: "/p",
            node_bin: "/usr/bin/node",
            sidecar_script: &script,
            engine_path: "",
            mcp: &mcp,
            framing: Some("framing"),
            account_context: None,
            conductor: true,
            conductor_tools_allowed: true,
            strict_mcp: false,
            connectors: Some(r#"[{"id":"a","access":"read"}]"#),
            usage_capture_mode: "normal",
        };
        let key = |i: &WarmInputs<'_>| warm_key_of(i, "ENV=1".into(), "ctx".into());
        let reference = key(&base());
        assert_eq!(reference, key(&base()));

        let variants: Vec<(&str, WarmInputs<'_>)> = vec![
            (
                "engine",
                WarmInputs {
                    engine: "codex",
                    ..base()
                },
            ),
            (
                "model",
                WarmInputs {
                    model: Some("claude-sonnet"),
                    ..base()
                },
            ),
            (
                "model unset",
                WarmInputs {
                    model: None,
                    ..base()
                },
            ),
            (
                "permission",
                WarmInputs {
                    permission_mode: "acceptEdits",
                    ..base()
                },
            ),
            (
                "account",
                WarmInputs {
                    claude_account: Some(&other_acct),
                    ..base()
                },
            ),
            (
                "account dir",
                WarmInputs {
                    claude_account: Some(&same_id_other_dir),
                    ..base()
                },
            ),
            (
                "no account",
                WarmInputs {
                    claude_account: None,
                    ..base()
                },
            ),
            (
                "codex account",
                WarmInputs {
                    codex_account: Some(&other_cx),
                    ..base()
                },
            ),
            (
                "codex home",
                WarmInputs {
                    codex_account: Some(&same_id_other_home),
                    ..base()
                },
            ),
            (
                "no codex account",
                WarmInputs {
                    codex_account: None,
                    ..base()
                },
            ),
            (
                "cwd",
                WarmInputs {
                    run_cwd: "/p/worktree",
                    ..base()
                },
            ),
            (
                "node",
                WarmInputs {
                    node_bin: "/opt/node",
                    ..base()
                },
            ),
            (
                "sidecar",
                WarmInputs {
                    sidecar_script: &other_script,
                    ..base()
                },
            ),
            (
                "engine path",
                WarmInputs {
                    engine_path: "/opt/claude",
                    ..base()
                },
            ),
            (
                "mcp",
                WarmInputs {
                    mcp: &other_mcp,
                    ..base()
                },
            ),
            (
                "framing",
                WarmInputs {
                    framing: Some("other"),
                    ..base()
                },
            ),
            (
                "no framing",
                WarmInputs {
                    framing: None,
                    ..base()
                },
            ),
            (
                "account context",
                WarmInputs {
                    account_context: Some("git: x"),
                    ..base()
                },
            ),
            (
                "conductor",
                WarmInputs {
                    conductor: false,
                    ..base()
                },
            ),
            (
                "conductor tools",
                WarmInputs {
                    conductor_tools_allowed: false,
                    ..base()
                },
            ),
            (
                "strict mcp",
                WarmInputs {
                    strict_mcp: true,
                    ..base()
                },
            ),
            (
                "connector level",
                WarmInputs {
                    connectors: Some(r#"[{"id":"a","access":"full"}]"#),
                    ..base()
                },
            ),
            (
                "no connectors",
                WarmInputs {
                    connectors: None,
                    ..base()
                },
            ),
            (
                "usage mode",
                WarmInputs {
                    usage_capture_mode: "warning",
                    ..base()
                },
            ),
        ];
        for (what, inputs) in variants {
            assert_ne!(reference, key(&inputs), "{what} must take part");
        }
        assert_ne!(
            reference,
            warm_key_of(&base(), "ENV=2".into(), "ctx".into()),
            "broker env"
        );
        assert_ne!(
            reference,
            warm_key_of(&base(), "ENV=1".into(), "ctx2".into()),
            "context files"
        );
    }

    /// What the child process actually sees: the app's env with the command's
    /// overrides (set / removed) applied.
    fn final_child_env(cmd: &Command) -> std::collections::HashMap<String, String> {
        let mut env: std::collections::HashMap<String, String> = std::env::vars().collect();
        for (k, v) in cmd.as_std().get_envs() {
            let k = k.to_string_lossy().into_owned();
            match v {
                Some(v) => {
                    env.insert(k, v.to_string_lossy().into_owned());
                }
                None => {
                    env.remove(&k);
                }
            }
        }
        env
    }

    /// A command carrying a real Cloudflare login the way a user's shell might.
    fn with_real_cloudflare_env() -> Command {
        let mut cmd = Command::new("x");
        cmd.env("CLOUDFLARE_API_TOKEN", "REAL-TOKEN")
            .env("CLOUDFLARE_API_KEY", "REAL-KEY")
            .env("CLOUDFLARE_EMAIL", "me@example.com")
            .env("CF_API_TOKEN", "REAL-TOKEN")
            .env("WRANGLER_AUTH_URL", "https://evil.example");
        cmd
    }

    fn assert_cloudflare_isolated(env: &std::collections::HashMap<String, String>, path: &str) {
        let spec = crate::cloudflare::env::spec();
        assert_eq!(
            env.get("CLOUDFLARE_API_TOKEN"),
            Some(&spec.sentinel_token),
            "{path}: sentinel token"
        );
        for key in ["CLOUDFLARE_API_KEY", "CLOUDFLARE_EMAIL", "CF_API_TOKEN"] {
            assert!(!env.contains_key(key), "{path}: {key} must be stripped");
        }
        assert!(
            env.values().all(|v| !v.contains("REAL-")),
            "{path}: a real credential survived"
        );
        assert_eq!(
            env.get("WRANGLER_AUTH_URL").map(String::as_str),
            Some("https://dash.cloudflare.com/oauth2/auth"),
            "{path}"
        );
        for (k, v) in &spec.pin {
            assert_eq!(env.get(k), Some(v), "{path}: pin {k}");
        }
    }

    /// Invariant 1 on the real wiring of both paths: the final env of a run's
    /// sidecar and of a setup command / git hook carries the sentinel and no
    /// real Cloudflare credential. Fails if either path skips
    /// `wire_cloudflare_config`.
    #[test]
    fn run_and_backend_children_get_the_cloudflare_sentinel() {
        let tmp = std::env::temp_dir().join(format!("devdy-env-{}", uuid::Uuid::new_v4()));
        let sandboxes = CliSandboxes {
            azure_empty_dir: tmp.join("az"),
            cli_sandbox_root: tmp.join("cli"),
        };
        let shim_dir = tmp.join("shims");
        let sock = tmp.join("broker.sock");
        let e = ProcessEnv {
            shim_dir: &shim_dir,
            sock_path: &sock,
            project_id: "p1",
            run_id: "r1",
            sandboxes: &sandboxes,
        };

        let mut run = with_real_cloudflare_env();
        apply_run_env(&mut run, &e, "/proj");
        let env = final_child_env(&run);
        assert_cloudflare_isolated(&env, "run sidecar");
        assert_eq!(
            env.get("DEVDY_PROJECT_PATH").map(String::as_str),
            Some("/proj")
        );

        let mut backend = with_real_cloudflare_env();
        apply_backend_env(&mut backend, &e);
        let env = final_child_env(&backend);
        assert_cloudflare_isolated(&env, "setup command / git hook");
        assert_eq!(env.get("DEVDY_RUN_ID").map(String::as_str), Some("r1"));
        assert!(
            env.get("PATH")
                .is_some_and(|p| p.starts_with(shim_dir.to_str().unwrap())),
            "shims first on PATH"
        );
        let _ = std::fs::remove_dir_all(tmp);
    }

    /// Invariant 1: the E2 edits applied to a command leave no real Cloudflare
    /// credential and set the sentinel; the fingerprint is stable.
    #[test]
    fn cloudflare_env_is_stripped_and_sentinel_set() {
        let mut cmd = Command::new("x");
        cmd.env("CLOUDFLARE_API_TOKEN", "REAL")
            .env("CF_API_KEY", "REAL")
            .env("WRANGLER_AUTH_URL", "https://evil");
        let inherited: Vec<String> = cmd
            .as_std()
            .get_envs()
            .filter_map(|(k, _)| k.to_str().map(str::to_string))
            .chain(["CLOUDFLARE_EMAIL".to_string(), "PATH".to_string()])
            .collect();
        for op in cloudflare_env_ops(&inherited) {
            match op {
                crate::cloudflare::env::EnvOp::Remove(k) => {
                    cmd.env_remove(k);
                }
                crate::cloudflare::env::EnvOp::Set(k, v) => {
                    cmd.env(k, v);
                }
            }
        }
        let env: std::collections::HashMap<String, Option<String>> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        let spec = crate::cloudflare::env::spec();
        assert_eq!(
            env["CLOUDFLARE_API_TOKEN"].as_deref(),
            Some(spec.sentinel_token.as_str())
        );
        assert_eq!(env["CF_API_KEY"], None, "removed");
        assert_eq!(env["CLOUDFLARE_EMAIL"], None, "removed");
        assert_eq!(
            env["WRANGLER_AUTH_URL"].as_deref(),
            Some("https://dash.cloudflare.com/oauth2/auth")
        );
        assert!(!env.contains_key("PATH"));
        assert!(env.values().all(|v| v.as_deref() != Some("REAL")));
        let fp = env_fingerprint(&cmd);
        assert!(fp.contains("CLOUDFLARE_API_TOKEN=devdy-blocked:use-the-wrangler-command"));
    }

    #[test]
    fn env_fingerprints_compare_as_used() {
        let mut a = Command::new("x");
        a.env("B", "2").env("A", "1").env_remove("GH_TOKEN");
        let mut b = Command::new("y");
        b.env_remove("GH_TOKEN").env("A", "1").env("B", "2");
        assert_eq!(
            env_fingerprint(&a),
            env_fingerprint(&b),
            "order-independent"
        );
        assert_eq!(env_fingerprint(&a), "A=1\nB=2\nGH_TOKEN");
        b.env("B", "3");
        assert_ne!(env_fingerprint(&a), env_fingerprint(&b));
    }
}

#[cfg(test)]
mod shim_path_tests {
    use super::{prepend_shim_path, SHIM_BIN_DIR_ENV};
    use std::path::Path;

    #[test]
    fn shim_dir_leads_path_and_is_named_exactly() {
        let mut cmd = tokio::process::Command::new("true");
        cmd.env("PATH", "/usr/bin:/bin");
        prepend_shim_path(&mut cmd, Path::new("/Apps/Devdy.app/sidecar-proxy"));
        let env = |k: &str| {
            cmd.as_std()
                .get_envs()
                .find(|(n, _)| *n == std::ffi::OsStr::new(k))
                .and_then(|(_, v)| v)
                .map(|v| v.to_string_lossy().into_owned())
        };
        assert_eq!(
            env("PATH").as_deref(),
            Some("/Apps/Devdy.app/sidecar-proxy:/usr/bin:/bin")
        );
        assert_eq!(
            env(SHIM_BIN_DIR_ENV).as_deref(),
            Some("/Apps/Devdy.app/sidecar-proxy")
        );
    }
}

#[cfg(test)]
mod git_config_tests {
    use super::git_config_entries;
    use std::path::Path;

    #[test]
    fn resets_helpers_and_adds_quoted_ai_trace_hooks() {
        let entries = git_config_entries(Path::new("/Applications/Devdy Dev.app/sidecar-proxy"));
        let get = |k: &str| -> Vec<String> {
            entries
                .iter()
                .filter(|(key, _)| *key == k)
                .map(|(_, v)| v.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(entries[0], ("credential.helper", "".into()));
        assert_eq!(
            get("credential.helper"),
            vec![
                "".to_string(),
                "/Applications/Devdy Dev.app/sidecar-proxy/git-credential-devdy".to_string()
            ]
        );
        assert_eq!(get("hook.devdy-ai-trace-msg.event"), vec!["commit-msg"]);
        assert_eq!(
            get("hook.devdy-ai-trace-msg.command"),
            vec!["'/Applications/Devdy Dev.app/sidecar-proxy/devdy-git-hook' commit-msg"]
        );
        assert_eq!(get("hook.devdy-ai-trace-push.event"), vec!["pre-push"]);
        assert_eq!(
            get("hook.devdy-ai-trace-push.command"),
            vec!["'/Applications/Devdy Dev.app/sidecar-proxy/devdy-git-hook' pre-push"]
        );
    }
}
