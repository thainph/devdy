use crate::commands::codex_app_server::apply_codex_home;
use crate::commands::github::RunRecord;
use crate::db::Db;
use crate::runs::broker::BrokerHandle;
use crate::engines::{Engine, EngineLease};
use crate::runs::sidecar::{
    apply_claude_config_dir, apply_mcp_tool_timeout, apply_node_env, augment_command_path,
    detach_sidecar_process_group, drain_sidecar, kill_process_group, resolve_engine,
    resolve_sidecar, sdk_permission_mode,
};
use crate::runs::ssh_access::{self, SshAccessGuard};
use crate::runs::stdin_writer::SidecarInput;
use crate::runs::{BrokerRunCtx, BrokerRunGuard, BrokerRuns, RunHandles, RunRegistry};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tokio::process::Command;
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

/// A pasted/attached image carried on a user turn. `data` is raw base64 (no
/// `data:` prefix). Both sidecars accept base64: Claude as an image content
/// block, Codex as a `data:` URL `image_url` input item — so no temp file.
#[derive(Debug, Clone, Deserialize)]
pub struct ImageAttachment {
    pub media_type: String,
    pub data: String,
}

#[derive(Debug, Deserialize)]
pub struct StartRunPayload {
    pub run_id: String,
    /// Per-run override of permission mode. When None we fall back to settings.default_permission_mode.
    pub permission_mode_override: Option<String>,
    /// Custom user prompt to use instead of the default analyze/review template.
    /// The file reference is still appended automatically.
    pub prompt_override: Option<String>,
    /// Images pasted into the composer for the first turn.
    #[serde(default)]
    pub images: Vec<ImageAttachment>,
    /// Proceed even when the global token budget is exceeded (user confirmed).
    #[serde(default)]
    pub override_budget: bool,
    /// Extra text appended to the system prompt, on top of any git-account
    /// context. Used by the Conductor to inject role/orchestration framing.
    #[serde(default)]
    pub append_system_prompt: Option<String>,
    /// When set, this run is a Conductor: inject the loopback `conductor` MCP
    /// server (Streamable HTTP) carrying this bearer token so the run can drive
    /// worker sessions via the `session_*` tools. `None` for ordinary runs.
    #[serde(default)]
    pub conductor_token: Option<String>,
}

/// JSON the sidecar consumes on its `prompt` line: a flat array of
/// `{ media_type, data }` the sidecar formats per engine.
fn images_payload(images: &[ImageAttachment]) -> Vec<serde_json::Value> {
    images
        .iter()
        .map(|img| serde_json::json!({ "media_type": img.media_type, "data": img.data }))
        .collect()
}

/// Stream-json `content` for the persisted log. With images, content becomes a
/// block array (Claude-shaped image blocks) so the history view re-renders the
/// thumbnails; without images it stays a plain string for back-compat.
fn log_user_content(text: &str, images: &[ImageAttachment]) -> serde_json::Value {
    if images.is_empty() {
        return serde_json::Value::String(text.to_string());
    }
    let mut blocks: Vec<serde_json::Value> = Vec::new();
    if !text.is_empty() {
        blocks.push(serde_json::json!({ "type": "text", "text": text }));
    }
    for img in images {
        blocks.push(serde_json::json!({
            "type": "image",
            "source": { "type": "base64", "media_type": img.media_type, "data": img.data },
        }));
    }
    serde_json::Value::Array(blocks)
}

/// A user record for the persisted log, stamped like the engines' own records
/// (`2026-11-29T12:33:01.704Z`) so the chat can show when the message was sent.
fn log_user_record(content: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "timestamp": log_timestamp(),
    })
}

fn log_timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

async fn claude_usage_capture_mode(db: &Db, claude_account_id: Option<&str>) -> &'static str {
    match crate::commands::stats::budget_status_for(db, "claude", claude_account_id).await {
        Ok(status) if status.source == "plan" && (status.is_warning || status.is_over) => "warning",
        _ => "normal",
    }
}

/// First prompt of a PR run started without one: the review prompt for a
/// review, a fix request for a `pr_fix` run (My PRs "Address feedback" always
/// passes its own, listing the feedback).
fn default_pr_prompt<'a>(run_type: &str, review_prompt: &'a str) -> &'a str {
    if run_type == crate::commands::github::PR_FIX_RUN {
        "Address the open review feedback on this pull request (which I authored): fix it, commit and push to the same branch, then sum up what you changed per thread."
    } else {
        review_prompt
    }
}

#[tauri::command]
pub async fn start_run(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    payload: StartRunPayload,
) -> Result<(), String> {
    start_run_inner(app, db.inner().clone(), registry.inner().clone(), payload).await
}

/// Core of [`start_run`] over owned clones so the Remote Control host agent
/// (FR-008 `start_run`) can launch a run from a background task without a Tauri
/// `State`. `Db` (SqlitePool) and `RunRegistry` (Arc) are cheap to clone.
///
/// SECURITY (BR-011/CON-05): the remote path MUST pass
/// `permission_mode_override = Some("default")`; this function honors whatever
/// override it is given, exactly as the command does — the lock is enforced by
/// the caller (the host agent) so the identical local behavior is preserved.
pub(crate) async fn start_run_inner(
    app: AppHandle,
    db: Db,
    registry: RunRegistry,
    payload: StartRunPayload,
) -> Result<(), String> {
    use sqlx::Row;
    let db = &db;
    let registry = &registry;

    // Load run + project info
    let run_row = sqlx::query(
        "SELECT r.id, r.project_id, r.type, r.ref_number, r.input_path, r.output_path, r.engine, r.status, r.model_pin,
                r.system_instruction, p.path as project_path, COALESCE(r.worktree_path, p.path) as run_cwd
         FROM runs r
         JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(&payload.run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let run_type: String = run_row.get("type");
    let project_id: String = run_row.get("project_id");
    let input_path: Option<String> = run_row.get("input_path");
    let output_path: Option<String> = run_row.get("output_path");
    let status: String = run_row.get("status");
    let project_path: String = run_row.get("project_path");
    // Where the session works: the project root, or its own worktree. Logs and
    // per-run scratch files stay under the project root either way.
    let run_cwd: String = run_row.get("run_cwd");
    require_worktree(&project_path, &run_cwd)?;
    // A live run is never relaunched over itself, and two launches never race:
    // per-run resources (broker registration, SSH dir) are keyed by run id, so a
    // losing launch would tear down the winner's. Held until registration.
    let claim = crate::runs::claim_run(registry, &payload.run_id)
        .await
        .ok_or_else(|| "Run is already active".to_string())?;
    let model_pin: Option<String> = run_row.get("model_pin");
    let stored_instruction: Option<String> = run_row.get("system_instruction");

    let is_session = run_type == "session";

    // Issue/PR runs need their cached input markdown; standalone sessions don't.
    // Prefer input_path, fall back to output_path only when still 'fetched'
    // (legacy rows pre-input_path migration).
    let input_path: Option<String> = if is_session {
        None
    } else {
        Some(
            input_path
                .or_else(|| {
                    if status == "fetched" {
                        output_path
                    } else {
                        None
                    }
                })
                .ok_or("No input file for this run — please re-fetch the issue/PR")?,
        )
    };

    // Load engine settings
    let settings_rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;

    // Debug builds only (see `resolve_sidecar`): a custom sidecar script.
    let mut sidecar_path = String::new();
    let mut codex_sidecar_path = String::new();
    let mut claude_model = String::new();
    let mut codex_model = String::new();
    let mut extra_args = String::new();
    // Fixed prompt for "Analyze issue"; the "Review PR" one is set in the PR
    // Inbox (custom text or a saved prompt). A per-run `custom_prompt` from the
    // payload still overrides both.
    let analyze_prompt =
        "Please analyze this GitHub issue and create a detailed implementation plan.".to_string();
    let review_prompt = if run_type == "review_pr" {
        crate::pr_inbox::review_prompt(db).await?
    } else {
        String::new()
    };
    let mut default_permission_mode = "default".to_string();
    let mut default_engine = "claude".to_string();

    for row in &settings_rows {
        let key: String = row.get("key");
        let value: String = row.get("value");
        match key.as_str() {
            "default_engine" => {
                if !value.trim().is_empty() {
                    default_engine = value;
                }
            }
            "sidecar_path" => sidecar_path = value,
            "codex_sidecar_path" => codex_sidecar_path = value,
            "claude_model" => claude_model = value,
            "codex_model" => codex_model = value,
            "extra_args" => extra_args = value,
            "default_permission_mode" => default_permission_mode = value,
            _ => {}
        }
    }

    // The engine is the run's own (set when it was created — from Settings'
    // `default_engine`, or the handoff's target), else the Settings default.
    // Never switched here: a restart on another engine would lose the run's
    // conversation; switching engine is a handoff to a new run.
    let existing_engine: Option<String> = run_row.get("engine");
    let engine = existing_engine
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_engine);

    // Every Claude spawn runs on the current default account (Settings /
    // auto-balance). The id is recorded on the run (for display and stats
    // only) when it is marked running — see `mark_start_running`.
    let claude_account = if engine == "claude" {
        crate::commands::claude_accounts::default_runtime_account(db).await?
    } else {
        None
    };
    let claude_account_id = claude_account.as_ref().map(|a| a.id.clone());
    // Likewise every Codex start (a fresh thread) runs on the current default
    // Codex account; None = the global `~/.codex`. Recorded the same way, plus
    // as the thread's origin (a resume stays on it, see `resume_codex_account`).
    let codex_account = if engine == "codex" {
        crate::commands::codex_accounts::default_runtime_account(db).await?
    } else {
        None
    };
    let codex_account_id = codex_account.as_ref().map(|a| a.id.clone());
    if let Some(account) = &codex_account {
        crate::commands::codex_accounts::ensure_runtime_login(db, account).await?;
    }

    // Global budget guardrail: refuse to start a new run when over budget
    // (real plan utilization for this engine's resolved account, or the
    // self-imposed token fallback), unless the user explicitly overrode it.
    crate::commands::stats::enforce_budget(
        db,
        &engine,
        claude_account_id.as_deref().or(codex_account_id.as_deref()),
        payload.override_budget,
    )
    .await?;

    let permission_mode = payload
        .permission_mode_override
        .filter(|v| is_valid_permission_mode(v))
        .unwrap_or_else(|| {
            if is_valid_permission_mode(&default_permission_mode) {
                default_permission_mode
            } else {
                "default".to_string()
            }
        });

    // Every top-level run launches as a conductor (any engine, any run type);
    // workers get `None`. Resolved here — not only by `start_conductor` — so
    // every start path (desktop, Remote Control, rerun/handoff) is covered.
    let conductor_launch = match app.try_state::<crate::conductor::ConductorState>() {
        Some(cst) => {
            crate::conductor::commands::ensure_conductor_launch(db, cst.inner(), &payload.run_id)
                .await?
        }
        None => None,
    };
    let conductor_token: Option<String> = payload
        .conductor_token
        .clone()
        .or_else(|| conductor_launch.as_ref().map(|c| c.token.clone()));
    // Role instruction (the caller's, else the one persisted for a worker) + the
    // session framing. Both engines get it: Claude as an appended system prompt,
    // Codex as thread developer instructions (which seeds the new thread).
    let instruction = payload
        .append_system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(stored_instruction);
    let extra_system_prompt: Option<String> =
        crate::conductor::run_framing(instruction.as_deref(), conductor_launch.as_ref());
    // A conductor outside bypass mode still runs its own orchestration tools
    // without a modal; only real work stays permission-gated.
    let auto_allow_conductor_tools =
        conductor_token.is_some() && permission_mode != "bypassPermissions";

    // Resolve the model: the run's pin (same engine only), else the Settings
    // model for the engine. An empty result means "let the engine pick its default".
    let engine_default_model = if engine == "codex" {
        codex_model
    } else {
        claude_model
    };
    let model = resolve_model_for_engine(&engine, model_pin, engine_default_model);

    let custom_prompt = payload
        .prompt_override
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let prompt = if is_session {
        // A session's prompt is purely the user's first message.
        custom_prompt
            .ok_or("Hãy nhập nội dung công việc để bắt đầu session.")?
            .to_string()
    } else if run_type == "analyze_issue" {
        let base = custom_prompt.unwrap_or(analyze_prompt.as_str());
        format!(
            "{}\n\nThe issue details are in: {}",
            base,
            input_path.as_deref().unwrap_or("")
        )
    } else {
        let base = custom_prompt.unwrap_or(default_pr_prompt(&run_type, &review_prompt));
        format!(
            "{}\n\nThe PR details are in: {}",
            base,
            input_path.as_deref().unwrap_or("")
        )
    };

    // For a session, derive a sidebar title from the first message (once).
    if is_session {
        let title = super::sessions::truncate(&prompt, super::sessions::TITLE_MAX_CHARS);
        let _ = sqlx::query("UPDATE runs SET title = ? WHERE id = ? AND title IS NULL")
            .bind(title.as_str())
            .bind(&payload.run_id)
            .execute(db)
            .await;
    }

    // Per-run scratch dir (also where the log lands).
    let runs_dir = Path::new(&project_path).join(".devdy").join("runs");
    fs::create_dir_all(&runs_dir).map_err(|e| e.to_string())?;
    let log_path = runs_dir.join(format!("{}.log", payload.run_id));

    // Build extra args vec
    let extra: Vec<String> = extra_args
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();

    let run_id = payload.run_id.clone();
    let db_pool = db.clone();
    let registry_arc = registry.clone();
    let session_id = Arc::new(TokioMutex::new(None::<String>));
    let log_buf = Arc::new(TokioMutex::new(String::new()));

    if engine == "claude" {
        // ---- Claude: drive the Agent-SDK sidecar (keeps subscription auth) ----
        // Managed node + claude (spec: engine manager); a missing engine fails
        // here with its `{ code, engine, message }`.
        let launch = resolve_sidecar(&app, Engine::Claude, &sidecar_path)?;
        let node_bin = launch.node_bin();
        let engine_path = launch.engine.bin.to_string_lossy().into_owned();
        let mut cmd = launch.command();
        cmd.current_dir(&run_cwd);
        apply_mcp_tool_timeout(&mut cmd);
        // GĐ3: per-run credential broker + gh/glab shim. Prepends the shim dir to
        // PATH and sets DEVDY_BROKER_SOCK/DEVDY_PROJECT_ID. Fail-closed: no token
        // is ever placed on the sidecar env. Held in RunHandles for Drop cleanup.
        let (broker_run, ssh_access) = wire_broker(
            &app,
            db,
            &mut cmd,
            &payload.run_id,
            &project_id,
            &run_cwd,
        )
        .await?;
        let usage_capture_mode =
            claude_usage_capture_mode(db, claude_account.as_ref().map(|a| a.id.as_str())).await;
        cmd.env("DEVDY_USAGE_CAPTURE_MODE", usage_capture_mode);
        cmd.env("DEVDY_USAGE_POLL_MS", "60000");
        // Stream text/thinking deltas so the chat renders as the model writes.
        cmd.env("DEVDY_PARTIAL_MESSAGES", "1");
        // "Only use Devdy-managed MCP servers": the sidecar sets strictMcpConfig.
        let strict_mcp = crate::commands::mcp::strict_mcp_config_enabled(db).await;
        if strict_mcp {
            cmd.env("DEVDY_STRICT_MCP", "1");
        }
        // …plus the claude.ai connectors enabled for the project.
        let connectors = crate::commands::claude_connectors::run_connectors(db, &project_id, strict_mcp).await;
        crate::commands::claude_connectors::apply_connectors_env(&mut cmd, connectors.as_deref());
        if strict_mcp {
            crate::commands::claude_connectors::refresh_if_stale(&app, db);
        }
        if let Some(m) = &model {
            cmd.env("DEVDY_MODEL", m);
        }
        // Isolate this run to its resolved Claude account profile (clears inherited
        // auth env overrides). No-op when no managed account applies (legacy global).
        apply_claude_config_dir(&mut cmd, claude_account.as_ref().map(|a| a.config_dir.as_str()));
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        detach_sidecar_process_group(&mut cmd);
        cmd.kill_on_drop(true);

        // Inject the project's enabled MCP servers for the ACTUAL run engine
        // (QĐ-2). Claude gets the full 3-transport map via options.mcpServers;
        // MCP tools still flow through the existing canUseTool permission path.
        // Resolved before the spawn: nothing fallible may follow it.
        let (mcp, _skipped) = assemble_run_mcp(
            &app,
            &db_pool,
            "claude",
            &node_bin,
            &project_id,
            &run_cwd,
            &payload.run_id,
            conductor_token.is_some(),
        )
        .await?;
        // GĐ6 (AC1): describe the project's pre-wired git account(s) to Claude
        // via an appended system prompt. `None` when nothing is linked → no
        // field is added and the run behaves exactly as before (AC6). Never
        // contains a token — label/username/host metadata only.
        let account_context = crate::runs::broker::token::build_account_context(
            &db_pool,
            &project_id,
            Some(&payload.run_id),
        )
        .await;
        // What a follow-up must match to reuse this process once the turn ends.
        let warm_key = warm_key_for(
            &app,
            db,
            &WarmInputs {
                engine: "claude",
                model: model.as_deref(),
                permission_mode: &permission_mode,
                claude_account: claude_account.as_ref(),
                codex_account: None,
                run_cwd: &run_cwd,
                node_bin: &node_bin,
                sidecar_script: &launch.script,
                engine_path: &engine_path,
                mcp: &mcp,
                framing: extra_system_prompt.as_deref(),
                account_context: account_context.as_deref(),
                conductor: conductor_token.is_some(),
                conductor_tools_allowed: auto_allow_conductor_tools,
                strict_mcp,
                connectors: connectors.as_deref(),
                usage_capture_mode,
            },
            &payload.run_id,
            &project_id,
        )
        .await;

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn sidecar ({}): {}", node_bin, e))?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        // The sidecar's input writer exists from the start: no write to the pipe
        // ever happens on this task (a large first prompt or a sidecar stuck at
        // startup must not block start_run before the run is even registered).
        let input = child
            .stdin
            .take()
            .map(|w| SidecarInput::spawn(w, input_stall_hook(&app, &payload.run_id, &registry_arc, &log_path)));

        // Build the first turn (queued below, once the run is registered).
        let mut first_line: Option<String> = None;
        if input.is_some() {
            let mut options = serde_json::json!({
                "cwd": run_cwd,
                "permissionMode": sdk_permission_mode(&permission_mode),
                "model": model,
            });
            // Combine the git-account context with any caller-supplied system
            // prompt (the Conductor's orchestration framing) into one append.
            let mut append_parts: Vec<String> = Vec::new();
            if let Some(ctx) = &account_context {
                append_parts.push(ctx.clone());
            }
            if let Some(extra) = &extra_system_prompt {
                append_parts.push(extra.clone());
            }
            if !append_parts.is_empty() {
                options["appendSystemPrompt"] =
                    serde_json::Value::String(append_parts.join("\n\n"));
            }
            if auto_allow_conductor_tools {
                options["allowedTools"] =
                    serde_json::json!([crate::conductor::CONDUCTOR_TOOLS_ALLOW]);
            }
            if !mcp.is_null() {
                options["mcpServers"] = mcp;
            }
            let first = serde_json::json!({
                "type": "prompt",
                "text": prompt,
                "images": images_payload(&payload.images),
                "options": options,
            });
            first_line = Some(format!("{}\n", first));
        }

        // Record the initial user message in the log (the SDK doesn't echo it).
        {
            let mut buf = log_buf.lock().await;
            let synthetic = log_user_record(log_user_content(&prompt, &payload.images));
            buf.push_str(&synthetic.to_string());
            buf.push('\n');
        }

        let generation = crate::runs::next_generation();
        let (ctl, ctl_rx) = crate::runs::control_channel();
        let registered = register_spawned(
            db,
            registry,
            claim,
            &payload.run_id,
            RunHandles {
                generation,
                proc: crate::procs::track(
                    crate::procs::ProcSpec::new(crate::procs::ProcKind::Run, "Session")
                        .run(&payload.run_id, &project_id),
                    child.id(),
                ),
                pgid: child.id(),
                child,
                stdin: input.clone(),
                session_id: session_id.clone(),
                log_buf: log_buf.clone(),
                broker_run: Some(broker_run),
                ssh_access,
                ctl: Some(ctl),
            },
            mark_start_running(db, &payload.run_id, &engine, &model, &claude_account_id, &codex_account_id),
        )
        .await?;
        // A new (or restarted) run moves to the top of the phone's run browser too.
        crate::remote::live_lists::emit_runs_changed(&app);
        if !registered {
            return Ok(());
        }

        if let Some(key) = warm_key {
            crate::runs::warm::set_spawn_key(generation, key);
        }
        crate::runs::warm::set_spawn_leases(generation, launch.leases());
        tokio::spawn(drain_sidecar(
            app,
            run_id,
            run_cwd,
            stdout,
            stderr,
            db_pool,
            registry_arc,
            session_id,
            log_buf,
            log_path,
            false,
            generation,
            ctl_rx,
        ));
        // Registered and drained: now hand the first turn to the writer.
        queue_first_prompt(input.as_ref(), first_line);
        return Ok(());
    }

    // ---- Codex: drive the `codex app-server` sidecar (subscription auth) ----
    // Same NDJSON `_devdy_*` protocol as the Claude sidecar, so drain_sidecar,
    // the stream renderer, and the permission modal all work unchanged. (Replaces
    // the old one-shot `codex exec` path, which had no streaming/approval/multi-turn.)
    let _ = &extra; // codex tuning is now via sandbox/approval env, not exec args
    let launch = resolve_sidecar(&app, Engine::Codex, &codex_sidecar_path)?;
    let node_bin = launch.node_bin();
    let engine_path = launch.engine.bin.to_string_lossy().into_owned();
    let mut cmd = launch.command();
    cmd.current_dir(&run_cwd);
    apply_mcp_tool_timeout(&mut cmd);
    let (broker_run, ssh_access) = wire_broker(
        &app,
        db,
        &mut cmd,
        &payload.run_id,
        &project_id,
        &run_cwd,
    )
    .await?;
    cmd.env("DEVDY_PERMISSION_MODE", &permission_mode);
    if let Some(m) = &model {
        cmd.env("DEVDY_CODEX_MODEL", m);
    }
    // Isolate this run to its Codex account's own CODEX_HOME (clears inherited
    // auth env overrides). No-op with no managed account (global `~/.codex`).
    apply_codex_home(&mut cmd, codex_account.as_ref().map(|a| a.codex_home.as_path()));
    // Inject the project's enabled MCP servers for Codex (QĐ-2: actual engine).
    // Codex supports stdio + streamable HTTP; legacy SSE servers land in `skipped`.
    let (codex_mcp, mcp_skipped) = assemble_run_mcp(
        &app,
        &db_pool,
        "codex",
        &node_bin,
        &project_id,
        &run_cwd,
        &payload.run_id,
        conductor_token.is_some(),
    )
    .await?;
    if !codex_mcp.is_null() {
        cmd.env("DEVDY_CODEX_MCP", codex_mcp.to_string());
    }
    // Conductor framing / worker instruction → Codex developer instructions.
    if let Some(extra) = &extra_system_prompt {
        cmd.env("DEVDY_CODEX_DEVELOPER_INSTRUCTIONS", extra);
    }
    let account_context =
        crate::runs::broker::token::build_account_context(&db_pool, &project_id, Some(&payload.run_id))
            .await;
    // What a follow-up must match to reuse this process once the turn ends.
    let warm_key = warm_key_for(
        &app,
        db,
        &WarmInputs {
            engine: "codex",
            model: model.as_deref(),
            permission_mode: &permission_mode,
            claude_account: None,
            codex_account: codex_account.as_ref(),
            run_cwd: &run_cwd,
            node_bin: &node_bin,
            sidecar_script: &launch.script,
            engine_path: &engine_path,
            mcp: &codex_mcp,
            framing: extra_system_prompt.as_deref(),
            account_context: account_context.as_deref(),
            conductor: conductor_token.is_some(),
            conductor_tools_allowed: false,
            strict_mcp: false,
            connectors: None,
            usage_capture_mode: "",
        },
        &payload.run_id,
        &project_id,
    )
    .await;
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    detach_sidecar_process_group(&mut cmd);
    cmd.kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn codex sidecar ({}): {}", node_bin, e))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    // Input writer from the start; nothing writes the pipe on this task (see
    // the Claude path above).
    let input = child
        .stdin
        .take()
        .map(|w| SidecarInput::spawn(w, input_stall_hook(&app, &payload.run_id, &registry_arc, &log_path)));

    // Build the first turn (queued below, once the run is registered).
    let mut first_line: Option<String> = None;
    if input.is_some() {
        let prompt_text = account_context
            .as_ref()
            .map(|ctx| format!("{ctx}\n\nUser request:\n{prompt}"))
            .unwrap_or_else(|| prompt.clone());
        let first = serde_json::json!({
            "type": "prompt",
            "text": prompt_text,
            "images": images_payload(&payload.images),
        });
        first_line = Some(format!("{}\n", first));
    }

    // Record the initial user message in the log (the sidecar doesn't echo it).
    {
        let mut buf = log_buf.lock().await;
        let synthetic = log_user_record(log_user_content(&prompt, &payload.images));
        buf.push_str(&synthetic.to_string());
        buf.push('\n');

        // Codex app-server does not support legacy SSE. When such servers are dropped,
        // surface a one-line note in the run log so the user knows what/why.
        if !mcp_skipped.is_empty() {
            let text = format!(
                "Bỏ qua {} MCP server SSE vì Codex chỉ hỗ trợ stdio/streamable HTTP: {}",
                mcp_skipped.len(),
                mcp_skipped.join(", ")
            );
            let note = log_user_record(serde_json::Value::String(text));
            buf.push_str(&note.to_string());
            buf.push('\n');
        }
    }

    let generation = crate::runs::next_generation();
    let (ctl, ctl_rx) = crate::runs::control_channel();
    let registered = register_spawned(
        db,
        registry,
        claim,
        &payload.run_id,
        RunHandles {
            generation,
            proc: crate::procs::track(
                crate::procs::ProcSpec::new(crate::procs::ProcKind::Run, "Session")
                    .run(&payload.run_id, &project_id),
                child.id(),
            ),
            pgid: child.id(),
            child,
            stdin: input.clone(),
            session_id: session_id.clone(),
            log_buf: log_buf.clone(),
            broker_run: Some(broker_run),
            ssh_access,
            ctl: Some(ctl),
        },
        mark_start_running(db, &payload.run_id, &engine, &model, &claude_account_id, &codex_account_id),
    )
    .await?;
    crate::remote::live_lists::emit_runs_changed(&app);
    if !registered {
        return Ok(());
    }

    if let Some(key) = warm_key {
        crate::runs::warm::set_spawn_key(generation, key);
    }
    crate::runs::warm::set_spawn_leases(generation, launch.leases());
    tokio::spawn(drain_sidecar(
        app,
        run_id,
        run_cwd,
        stdout,
        stderr,
        db_pool,
        registry_arc,
        session_id,
        log_buf,
        log_path,
        false,
        generation,
        ctl_rx,
    ));
    // Registered and drained: now hand the first turn to the writer.
    queue_first_prompt(input.as_ref(), first_line);
    Ok(())
}

/// Mark a fresh start `running` (see `register_spawned` for when). Persists the
/// resolved model so the History list and composer can show which model the
/// session actually runs on (NULL means the engine's own default was used),
/// and the account it runs on (NULL: the global `~/.claude` / `~/.codex`). A
/// Codex start also records that account as its new thread's origin.
async fn mark_start_running(
    db: &Db,
    run_id: &str,
    engine: &str,
    model: &Option<String>,
    claude_account_id: &Option<String>,
    codex_account_id: &Option<String>,
) -> Result<(), String> {
    let started_at = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        // A fresh start is a fresh Codex thread, re-seeded by its own thread/start
        // developer instructions (the sidecar reports `_devdy_framing_seeded`).
        "UPDATE runs SET status = 'running', engine = ?, model = ?, \
         claude_account_id = CASE WHEN ? = 'claude' THEN ? ELSE claude_account_id END, \
         codex_account_id = CASE WHEN ? = 'codex' THEN ? ELSE codex_account_id END, \
         codex_account_origin = CASE WHEN ? = 'codex' THEN ? ELSE codex_account_origin END, \
         started_at = ?, last_activity_at = ?, framing_seeded = 0 WHERE id = ?",
    )
    .bind(engine)
    .bind(model)
    .bind(engine)
    .bind(claude_account_id)
    .bind(engine)
    .bind(codex_account_id)
    .bind(engine)
    .bind(codex_account_id)
    .bind(&started_at)
    .bind(&started_at)
    .bind(run_id)
    .execute(db)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Kill a sidecar spawned for a launch that then failed, with its group.
fn abort_spawned(child: &mut tokio::process::Child) {
    if let Some(pgid) = child.id() {
        kill_process_group(pgid);
    }
    let _ = child.start_kill();
}

/// Finish a launch: mark the run `running` (`mark`), then register its handles
/// and release the launch claim. Only once the sidecar is spawned — so a launch
/// that fails earlier never leaves the run stuck `running` — and under the
/// handover gate, so the previous turn's final status write can't land on top
/// of this one and its `run:done` precedes this turn's `run:activated`. On
/// failure the just-spawned sidecar is killed.
///
/// Returns false when a cancel arrived during the launch: the sidecar is then
/// killed and the run left `cancelled` — exactly as if it had been stopped
/// before it started — and the caller must not drain or prompt it.
async fn register_spawned(
    db: &Db,
    registry: &RunRegistry,
    claim: crate::runs::RunClaim,
    run_id: &str,
    mut handles: RunHandles,
    mark: impl std::future::Future<Output = Result<(), String>>,
) -> Result<bool, String> {
    let _gate = crate::runs::handover_gate().lock().await;
    if claim.cancelled() {
        abort_spawned(&mut handles.child);
        return Ok(false);
    }
    if let Err(e) = mark.await {
        abort_spawned(&mut handles.child);
        return Err(e);
    }
    let mut reg = registry.lock().await;
    // Decided under the registry lock, which `cancel_launch` also takes: a cancel
    // either flagged this launch already, or comes after and finds it registered.
    if claim.cancelled() {
        drop(reg);
        abort_spawned(&mut handles.child);
        // `mark` may have landed after the cancel's own status write.
        let _ = sqlx::query(
            "UPDATE runs SET status = 'cancelled', finished_at = COALESCE(finished_at, ?) WHERE id = ?",
        )
        .bind(chrono::Utc::now().to_rfc3339())
        .bind(run_id)
        .execute(db)
        .await;
        return Ok(false);
    }
    let refused = crate::runs::try_register(&mut reg, run_id, handles);
    drop(reg);
    // Registered (the entry now keeps other launches out) or refused: either way
    // this launch is over.
    drop(claim);
    match refused {
        None => Ok(true),
        // Unreachable while the claim is held; kept as a last line of defence.
        Some(mut refused) => {
            abort_spawned(&mut refused.child);
            Err("Run is already active".to_string())
        }
    }
}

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

fn is_valid_permission_mode(mode: &str) -> bool {
    matches!(
        mode,
        "default" | "acceptEdits" | "bypassPermissions" | "plan" | "auto" | "dontAsk"
    )
}

/// Resolve the `sidecar-proxy/` directory holding brokered tool shims. Mirrors
/// `resolve_sidecar_script`: explicit `DEVDY_SHIM_DIR` env → bundled
/// `<resource_dir>/sidecar-proxy` → dev fallback `<crate>/../sidecar-proxy`.
fn resolve_shim_dir(app: &AppHandle) -> Result<PathBuf, String> {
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
fn prepend_shim_path(cmd: &mut Command, shim_dir: &Path) {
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
const SHIM_BIN_DIR_ENV: &str = "DEVDY_SHIM_BIN_DIR";

/// The MCP map for a run on `engine` ("claude" | "codex"): the project's
/// enabled servers plus the built-ins — `devdy` and `google` unless switched off,
/// and the loopback `conductor` server for a conductor run. Credentials are left
/// to the broker (see `McpLaunch`), so the map is safe to put on a command line.
/// Returns the map (`Null` when empty) and the servers skipped for the engine.
#[allow(clippy::too_many_arguments)]
async fn assemble_run_mcp(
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
            ssh.as_ref().map(|(_, config, sock)| (config.as_path(), sock.as_path())),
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
    let map = match (is_conductor, app.try_state::<crate::conductor::ConductorState>()) {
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
async fn wire_broker(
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
async fn wire_broker_env(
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
    apply_run_env(cmd, &ProcessEnv { shim_dir: &shim_dir, sock_path, project_id, run_id, sandboxes: &sandboxes }, project_path);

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
    fn resolve(app: &AppHandle) -> Self {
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
fn apply_process_env(cmd: &mut Command, e: &ProcessEnv) {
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
fn apply_run_env(cmd: &mut Command, e: &ProcessEnv, project_path: &str) {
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
fn apply_backend_env(cmd: &mut Command, e: &ProcessEnv) {
    augment_command_path(cmd);
    apply_process_env(cmd, e);
}

/// The env a run's sidecar gets from [`wire_broker_env`] (plus the PATH and MCP
/// timeout every run gets), as one comparable string: a warm process is only
/// reused while it would be wired the same way (commit identity, AWS account…).
async fn broker_env_fingerprint(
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
    wire_broker_env(app, db, &mut cmd, &sock_path, run_id, project_id, project_path).await?;
    Ok(env_fingerprint(&cmd))
}

/// A command's env overrides, sorted, one `KEY=value` (or `KEY` for a removal)
/// per line.
fn env_fingerprint(cmd: &Command) -> String {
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
struct WarmInputs<'a> {
    engine: &'a str,
    model: Option<&'a str>,
    permission_mode: &'a str,
    claude_account: Option<&'a crate::commands::claude_accounts::ClaudeRuntimeAccount>,
    /// A Codex run's account (its CODEX_HOME holds the login and the thread).
    codex_account: Option<&'a crate::commands::codex_accounts::CodexRuntimeAccount>,
    run_cwd: &'a str,
    node_bin: &'a str,
    sidecar_script: &'a Path,
    /// The managed claude / codex binary (its path names the version).
    engine_path: &'a str,
    mcp: &'a serde_json::Value,
    /// Conductor framing / worker instruction.
    framing: Option<&'a str>,
    /// Git account context (an appended system prompt / first-prompt prefix).
    account_context: Option<&'a str>,
    conductor: bool,
    conductor_tools_allowed: bool,
    strict_mcp: bool,
    /// The claude.ai connectors passed to a strict Claude run, with their
    /// levels and known tools (`claude_connectors::run_connectors`).
    connectors: Option<&'a str>,
    usage_capture_mode: &'a str,
}

fn warm_key_of(i: &WarmInputs<'_>, broker_env: String, context: String) -> crate::runs::warm::WarmKey {
    crate::runs::warm::WarmKey::new()
        .with("engine", i.engine)
        .with_opt("model", i.model)
        .with("permission_mode", i.permission_mode)
        .with_opt("claude_account", i.claude_account.map(|a| a.id.as_str()))
        .with_opt("claude_config_dir", i.claude_account.map(|a| a.config_dir.as_str()))
        .with_opt("codex_account", i.codex_account.map(|a| a.id.as_str()))
        .with_opt("codex_home", i.codex_account.and_then(|a| a.codex_home.to_str()))
        .with("cwd", i.run_cwd)
        .with("node", i.node_bin)
        .with("sidecar", i.sidecar_script.to_string_lossy())
        .with("node_flags", crate::runs::sidecar::sidecar_node_flags(i.engine).join(" "))
        .with("engine_path", i.engine_path)
        .with("mcp", i.mcp.to_string())
        .with_opt("framing", i.framing)
        .with_opt("account_context", i.account_context)
        .with("conductor", i.conductor.to_string())
        .with("conductor_tools_allowed", i.conductor_tools_allowed.to_string())
        .with("strict_mcp", i.strict_mcp.to_string())
        .with_opt("connectors", i.connectors)
        .with("usage_capture_mode", i.usage_capture_mode)
        .with("broker_env", broker_env)
        .with("context_files", context)
}

/// [`warm_key_of`] plus the parts read from outside: the broker env and the
/// rule / skill / settings files the engine loads at start. None when either
/// can't be read (the process is then simply never reused).
async fn warm_key_for(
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
fn require_worktree(project_path: &str, run_cwd: &str) -> Result<(), String> {
    if run_cwd != project_path && !Path::new(run_cwd).is_dir() {
        return Err(format!("worktree_gone: this session's worktree no longer exists ({run_cwd})"));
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
        },
    );
    let shim_dir = resolve_shim_dir(app)?;
    let sandboxes = CliSandboxes::resolve(app);
    // Same cloud / CLI isolation as a run: no inherited AWS / Azure /
    // Cloudflare / gh / glab credentials reach a setup command or a git hook.
    apply_backend_env(
        cmd,
        &ProcessEnv { shim_dir: &shim_dir, sock_path: &sock_path, project_id, run_id: call_id, sandboxes: &sandboxes },
    );
    wire_commit_identity(cmd, db, project_id).await;
    wire_aws_config(app, db, cmd, project_id).await;
    apply_node_env(cmd, &node);
    Ok(BackendCommandGuard { _broker: guard, _node: node })
}

/// Held until a [`wire_backend_command`] command has finished: its broker
/// registration and the node version its shims run on.
pub(crate) struct BackendCommandGuard {
    _broker: BrokerRunGuard,
    _node: EngineLease,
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
fn wire_git_config(cmd: &mut Command, shim_dir: &Path) {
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

fn git_config_entries(shim_dir: &Path) -> Vec<(&'static str, std::ffi::OsString)> {
    // The helper path is absolute → independent of PATH resolution.
    let helper = shim_dir.join("git-credential-devdy").into_os_string();
    // A hook command runs through the shell with the hook's arguments appended;
    // the app bundle path may contain spaces.
    let hook = super::mcp::sh_quote(&shim_dir.join("devdy-git-hook").to_string_lossy());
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
        ("hook.devdy-ai-trace-msg.command", format!("{hook} commit-msg").into()),
        ("hook.devdy-ai-trace-push.event", "pre-push".into()),
        ("hook.devdy-ai-trace-push.command", format!("{hook} pre-push").into()),
    ]
}

async fn wire_aws_config(app: &AppHandle, db: &Db, cmd: &mut Command, project_id: &str) {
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
    cmd.env("AWS_SHARED_CREDENTIALS_FILE", project_dir.join("credentials"));
    cmd.env("AWS_SDK_LOAD_CONFIG", "1");
}

/// Strip inherited Azure / azurerm credential env from the sidecar and point
/// `AZURE_CONFIG_DIR` at the shared EMPTY sandbox, so nothing in the run
/// authenticates to Azure except through the broker-gated shims.
fn wire_azure_config(cmd: &mut Command, empty_dir: &Path) {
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
fn wire_cloudflare_config(cmd: &mut Command) {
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
fn cloudflare_env_ops(inherited: &[String]) -> Vec<crate::cloudflare::env::EnvOp> {
    crate::cloudflare::env::sidecar_env_ops(inherited.iter().map(String::as_str))
}

/// Token env vars gh / glab read on their own. The shims inject the
/// broker's token per call; an inherited one would bypass the broker.
const GIT_CLI_TOKEN_ENV: &[&str] = &[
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
fn wire_git_cli_config(cmd: &mut Command, root: &Path) {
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
async fn wire_commit_identity(cmd: &mut Command, db: &Db, project_id: &str) {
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

/// Mark a finished run's result as seen (`runs.seen_at`), which clears its
/// unread dot on every Remote Control device. A run still going, or already
/// seen since it last finished, is left alone. Returns whether it changed.
pub async fn mark_run_seen_inner(db: &Db, run_id: &str) -> Result<bool, String> {
    let done = sqlx::query(
        "UPDATE runs SET seen_at = ? WHERE id = ? AND status != 'running' \
         AND finished_at IS NOT NULL AND (seen_at IS NULL OR seen_at < finished_at)",
    )
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(run_id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(done.rows_affected() > 0)
}

/// The desktop shows a finished run. It only counts as seen while the user is
/// actually at the desktop (a run finishing on an unattended screen stays
/// unread on the phone).
#[tauri::command]
pub async fn mark_run_seen(app: AppHandle, db: State<'_, Db>, run_id: String) -> Result<(), String> {
    if !crate::remote::push::presence::desktop_in_use() {
        return Ok(());
    }
    if mark_run_seen_inner(db.inner(), &run_id).await? {
        crate::remote::live_lists::emit_runs_changed(&app);
    }
    Ok(())
}

#[tauri::command]
pub async fn cancel_run(
    registry: State<'_, RunRegistry>,
    db: State<'_, Db>,
    run_id: String,
) -> Result<(), String> {
    cancel_run_inner(registry.inner(), db.inner(), &run_id, true).await
}

/// Remove a run from the registry and kill its sidecar; false when it was not
/// live here. Writes nothing: the drain sees the missing entry as a cancel.
pub(crate) async fn stop_local_sidecar(registry: &RunRegistry, run_id: &str) -> bool {
    let handle = {
        let mut reg = registry.lock().await;
        let handle = reg.remove(run_id);
        if handle.is_none() {
            // Not live yet but maybe launching: that launch must not start it.
            crate::runs::cancel_launch(&reg, run_id);
        }
        handle
    };
    // Not live, but its finished turn's process may still be warm: let it go.
    crate::runs::warm::release(run_id);
    let Some(mut handles) = handle else { return false };
    // Its open prompts die with it. Cleared here, not left to its drain: a
    // resume may register the next turn first, and that drain then leaves the
    // run's prompts alone — stale ones would linger in every Inbox and answer
    // into the new sidecar.
    crate::runs::permission::clear_pending(run_id);
    // Kill the whole process group (node sidecar + claude/codex CLI), then
    // reap the node handle. Group kill prevents an orphaned CLI lingering.
    // The stored group id, not `child.id()`: once the drain has reaped the
    // sidecar, `id()` is None while its CLI/MCP descendants may live on.
    if let Some(pgid) = handles.pgid {
        kill_process_group(pgid);
    }
    let _ = handles.child.kill().await;
    true
}

/// Core of [`cancel_run`] over concrete refs so the Remote Control host agent
/// (FR-009 `cancel_run`) can reuse it without a Tauri `State`.
///
/// `stamp_activity`: whether this cancel counts as user activity and floats the
/// run in History. False when an agent (Conductor) cancels its own worker.
pub(crate) async fn cancel_run_inner(
    registry: &RunRegistry,
    db: &sqlx::SqlitePool,
    run_id: &str,
    stamp_activity: bool,
) -> Result<(), String> {
    let run_id = run_id.to_string();
    stop_local_sidecar(registry, &run_id).await;

    let cancelled_at = chrono::Utc::now().to_rfc3339();
    let sql = if stamp_activity {
        "UPDATE runs SET status = 'cancelled', finished_at = ?, last_activity_at = ? WHERE id = ?"
    } else {
        "UPDATE runs SET status = 'cancelled', finished_at = ?, last_activity_at = COALESCE(last_activity_at, ?) WHERE id = ?"
    };
    sqlx::query(sql)
        .bind(&cancelled_at)
        .bind(&cancelled_at)
        .bind(&run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct SendUserMessagePayload {
    pub run_id: String,
    pub content: String,
    /// Images pasted into the composer for this follow-up turn.
    #[serde(default)]
    pub images: Vec<ImageAttachment>,
    /// Proceed even when the global budget is exceeded (user confirmed).
    #[serde(default)]
    pub override_budget: bool,
    /// Should the run's turn end under this send, it is resumed to take it
    /// (see `send_user_message_inner`) with this permission mode — what the
    /// caller resumes the run with otherwise; None means the same as for
    /// `resume_run`: the settings' default mode. The model always follows the
    /// run's pin / Settings.
    #[serde(default)]
    pub resume_permission_mode: Option<String>,
}

/// A launch refused because the run is live, or another launch of it is under
/// way: every such error starts with this (callers match the prefix).
pub const RUN_ALREADY_ACTIVE: &str = "Run is already active";

pub fn is_already_active(e: &str) -> bool {
    e.starts_with(RUN_ALREADY_ACTIVE)
}

/// A follow-up whose run's turn ended under it, and could not be handed to the
/// run once that turn was over (it didn't end in time, or the resume failed).
pub const TURN_ENDED: &str = "TURN_ENDED: the turn just ended — send again";

/// How long a follow-up waits for the turn that ended under it to be over.
const TURN_END_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Where a prompt for a run can go right now.
enum PromptTarget {
    /// Live and taking input: its log tail and its input (the prompt is
    /// already counted on it, under the registry lock — see `end_turn_input`).
    Ready(Arc<TokioMutex<String>>, SidecarInput),
    /// Live, but its turn is ending: it takes no input any more.
    Ending,
    NotLive,
}

async fn prompt_target(registry: &RunRegistry, run_id: &str) -> PromptTarget {
    let reg = registry.lock().await;
    match reg.get(run_id) {
        None => PromptTarget::NotLive,
        Some(h) => match &h.stdin {
            Some(input) => {
                input.note_prompt();
                PromptTarget::Ready(h.log_buf.clone(), input.clone())
            }
            None => PromptTarget::Ending,
        },
    }
}

/// The input a follow-up for `run_id` goes to. A run that isn't live is an
/// error, as before. One whose turn ends under the send — it is ending, or
/// gone by the time it is looked at again — gets it all the same: once that
/// turn is over (at most `wait`), `resume` takes the run up again; a resume
/// refused as already active means another launch (a conductor wake, the
/// phone) is taking it up, and the message goes to that one once it is
/// registered.
pub(crate) async fn prompt_input<F, Fut>(
    registry: &RunRegistry,
    run_id: &str,
    wait: std::time::Duration,
    mut resume: F,
) -> Result<(Arc<TokioMutex<String>>, SidecarInput), String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut was_live = false;
    let mut resumed = false;
    let mut deadline = None;
    loop {
        let target = prompt_target(registry, run_id).await;
        let deadline = *deadline.get_or_insert_with(|| tokio::time::Instant::now() + wait);
        match target {
            PromptTarget::Ready(log_buf, input) => return Ok((log_buf, input)),
            PromptTarget::NotLive if !was_live => return Err("run not active".to_string()),
            _ if resumed => {
                // Another launch is taking the run up: wait for it to register.
                if tokio::time::Instant::now() >= deadline {
                    return Err(TURN_ENDED.to_string());
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            _ => {
                was_live = true;
                // The turn ended under this send. Wait for it to be over: off
                // the registry, then through the handover gate, under which its
                // end is written (status, `run:done`) after it unregisters — a
                // resume before that would still find it running.
                while registry.lock().await.contains_key(run_id) {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(TURN_ENDED.to_string());
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                drop(crate::runs::handover_gate().lock().await);
                // ...then take the run up again for this message.
                match resume().await {
                    Ok(()) => {}
                    Err(e) if is_already_active(&e) => {}
                    Err(e) => return Err(format!("{TURN_ENDED} ({e})")),
                }
                resumed = true;
            }
        }
    }
}

#[tauri::command]
pub async fn send_user_message(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    payload: SendUserMessagePayload,
) -> Result<(), String> {
    send_user_message_inner(&app, db.inner(), registry.inner(), payload, true).await?;
    // The turn stamped last_activity_at: the phone's run order follows.
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

/// Core of [`send_user_message`] over concrete refs so the Remote Control host
/// agent (FR-009 `send_chat_message`) can reuse it without a Tauri `State`.
///
/// `stamp_activity`: whether this turn counts as user activity and floats the
/// run in History. False for agent-sent turns (Conductor follow-ups and wakes),
/// so sessions don't reshuffle while the user isn't touching them.
pub(crate) async fn send_user_message_inner(
    app: &AppHandle,
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    payload: SendUserMessagePayload,
    stamp_activity: bool,
) -> Result<(), String> {
    // A follow-up turn consumes tokens like any other, so gate it too — against
    // the guardrail for this run's engine and the account the turn runs on (a
    // live run keeps the account it spawned with; a Claude resume takes the
    // default, a Codex resume its thread's own account).
    let engine: String = sqlx::query_scalar("SELECT engine FROM runs WHERE id = ?")
        .bind(&payload.run_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let account_id = crate::commands::stats::turn_account_id(db, &engine, Some(&payload.run_id)).await;
    crate::commands::stats::enforce_budget(
        db,
        &engine,
        account_id.as_deref(),
        payload.override_budget,
    )
    .await?;

    let text = payload.content.trim();
    // A turn must carry text or at least one image.
    if text.is_empty() && payload.images.is_empty() {
        return Err("empty message".to_string());
    }
    // Same for every caller (desktop, Remote Control, the Conductor): a turn
    // that ends under this send doesn't drop the message — the run is
    // resumed for it once that turn is over (see `prompt_input`).
    let resume = || {
        let (app, run_id) = (app.clone(), payload.run_id.clone());
        let (mode, override_budget) = (payload.resume_permission_mode.clone(), payload.override_budget);
        async move {
            use tauri::Manager;
            resume_run_with(
                app.clone(),
                app.state::<Db>(),
                app.state::<RunRegistry>(),
                run_id,
                mode,
                Some(override_budget),
                stamp_activity,
            )
            .await
        }
    };
    let (log_buf, input) = prompt_input(registry, &payload.run_id, TURN_END_WAIT, resume).await?;
    // A conductor just resumed out of `interrupted` (here or by an earlier
    // resume) learns what its workers did meanwhile.
    let with_note;
    let text = match crate::runs::recovery::take_status_note(db, &payload.run_id).await {
        Some(note) => {
            with_note = format!("{text}\n\n{note}");
            with_note.as_str()
        }
        None => text,
    };
    // Command the sidecar to run another turn with this user text + images.
    let send_line = format!(
        "{}\n",
        serde_json::json!({ "type": "prompt", "text": text, "images": images_payload(&payload.images) })
    );
    // For the persisted log we record the equivalent stream-json user message so
    // the history view renders it (parseStreamLog only understands stream-json).
    let log_line = format!(
        "{}\n",
        log_user_record(log_user_content(text, &payload.images))
    );
    let mut written = input.enqueue(send_line)?;
    // The user's record goes into the log and to the run's viewers once the
    // prompt is written — also when that is only after this call stopped
    // waiting for it (the session isn't reading its input yet).
    let log_buf_for_failure = log_buf.clone();
    let record = {
        let (app, run_id, log_buf, log_line) = (app.clone(), payload.run_id.clone(), log_buf, log_line);
        move || async move { log_user_turn(&app, &run_id, &log_buf, &log_line).await }
    };
    match tokio::time::timeout(crate::runs::stdin_writer::ACK_TIMEOUT, &mut written).await {
        Ok(Ok(Ok(()))) => record().await,
        Ok(Ok(Err(e))) => return Err(e),
        Ok(Err(_)) => return Err("run is not accepting input".to_string()),
        Err(_) => {
            // Queued, and written in order once the session reads again: the
            // run can't answer it before that, so it is logged now, ahead of
            // its answer. A write that fails after all says so in the log.
            record().await;
            let (app, run_id, log_buf) = (app.clone(), payload.run_id.clone(), log_buf_for_failure);
            tauri::async_runtime::spawn(async move {
                if let Ok(Err(e)) | Err(e) = written.await.map_err(|_| "input closed".to_string()) {
                    log_undelivered(&app, &run_id, &log_buf, &e).await;
                }
            });
            return Err(crate::runs::stdin_writer::INPUT_QUEUED.to_string());
        }
    }
    // The turn is now the run's newest activity. Stamped here rather than only on
    // `run:done` so the History row moves the moment the user hits send, even for
    // a turn that then runs for minutes.
    if stamp_activity {
        let _ = sqlx::query("UPDATE runs SET last_activity_at = ? WHERE id = ?")
            .bind(chrono::Utc::now().to_rfc3339())
            .bind(&payload.run_id)
            .execute(db)
            .await;
    }
    Ok(())
}

/// Log a user's turn and send it to the run's viewers as one of its stream
/// events, stamped under the log lock (see `append_log_record`), so a viewer
/// shows it once: live, or from the log it attached to.
async fn log_user_turn(app: &AppHandle, run_id: &str, log_buf: &Arc<TokioMutex<String>>, log_line: &str) {
    use tauri::Emitter;
    let mut buf = log_buf.lock().await;
    buf.push_str(log_line);
    let batch = format!(
        "{{\"seq\":{},\"events\":[{}]}}",
        crate::runs::next_emit_seq(),
        log_line.trim_end()
    );
    let _ = app.emit_str(&format!("run:events:{}", run_id), batch);
}

/// A queued prompt the session never took (its input broke): an error line in
/// the run, after the user's record logged for it.
async fn log_undelivered(app: &AppHandle, run_id: &str, log_buf: &Arc<TokioMutex<String>>, error: &str) {
    use tauri::Emitter;
    let (record, line) = match local_log_record("error", &format!("⚠ The message above was not delivered: {error}")) {
        Ok(r) => r,
        Err(_) => return,
    };
    let mut buf = log_buf.lock().await;
    buf.push_str(&record);
    let _ = app.emit(
        &format!("run:output:{}", run_id),
        serde_json::json!({
            "run_id": run_id, "line": line, "is_stderr": true, "level": "error",
            "seq": crate::runs::next_emit_seq(),
        }),
    );
}

#[tauri::command]
pub async fn end_run_input(registry: State<'_, RunRegistry>, run_id: String) -> Result<(), String> {
    let mut reg = registry.lock().await;
    let handle = reg
        .get_mut(&run_id)
        .ok_or_else(|| "run not active".to_string())?;
    // Dropping the run's input handle closes the pipe (after any queued lines),
    // which tells the sidecar to exit after finishing the current turn.
    handle.stdin.take();
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct RespondPermissionPayload {
    pub run_id: String,
    pub request_id: String,
    pub decision: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// AskUserQuestion answers (question text -> answer string). Folded into the
    /// tool's `updatedInput` by the sidecar so the model receives the selection.
    #[serde(default)]
    pub answers: Option<serde_json::Value>,
    /// Optional freeform text the user typed instead of a structured option.
    #[serde(default)]
    pub response: Option<String>,
    /// The user picked "always" (or the decision came from a standing
    /// allow-list). Forwarded to the sidecar so an engine with its own
    /// session-scoped approval cache (codex `acceptForSession`) can stop
    /// re-asking. Remote decisions are once-only (BR-016/AC-17) and never set it.
    #[serde(default)]
    pub remember: bool,
}

#[tauri::command]
pub async fn respond_permission(
    app: AppHandle,
    registry: State<'_, RunRegistry>,
    broker_approvals: State<'_, crate::runs::BrokerApprovals>,
    payload: RespondPermissionPayload,
) -> Result<(), String> {
    let (run_id, request_id) = (payload.run_id.clone(), payload.request_id.clone());
    match respond_permission_inner(registry.inner(), broker_approvals.inner(), payload).await {
        Ok(_) => {}
        // Someone else (a paired phone) answered first; the prompt is gone
        // either way, so there is nothing to report or to republish.
        Err(e) if e == PERMISSION_ALREADY_HANDLED => return Ok(()),
        Err(e) => return Err(e),
    }
    // Answered here: a paired phone still shows the prompt (its Inbox lists
    // every run's), so tell it to drop it. No-op with Remote Control off.
    if let Some(bus) = app.try_state::<crate::remote::RemoteBus>() {
        bus.publish(crate::remote::RemoteRunEvent::PermissionResolved { run_id, request_id });
    }
    Ok(())
}

/// Error of [`respond_permission_inner`] when the request is no longer open:
/// another surface answered it first, or it was withdrawn.
pub(crate) const PERMISSION_ALREADY_HANDLED: &str = "permission already handled";

/// Core of [`respond_permission`] over concrete refs so background tasks (the
/// Remote Control host agent, FR-007) can reuse the exact same permission-answer
/// path without a Tauri `State`. Same contract as the command.
///
/// The request is CLAIMED first (taken out of the pending store), so when the
/// desktop and a phone answer at once exactly one reaches the sidecar; the
/// other gets [`PERMISSION_ALREADY_HANDLED`] and writes nothing. A delivery
/// failure puts the request back so it can be retried. Returns the request.
pub(crate) async fn respond_permission_inner(
    registry: &RunRegistry,
    broker_approvals: &crate::runs::BrokerApprovals,
    payload: RespondPermissionPayload,
) -> Result<crate::runs::permission::PermissionRequestEvent, String> {
    if !matches!(payload.decision.as_str(), "allow" | "deny" | "ask") {
        return Err(format!("unknown permission decision: {}", payload.decision));
    }
    let Some(claimed) =
        crate::runs::permission::take_pending(&payload.run_id, &payload.request_id)
    else {
        return Err(PERMISSION_ALREADY_HANDLED.to_string());
    };
    // GĐ3: a broker-side `Ask` (gh/glab) registers its request_id here. If this
    // response matches one, resolve its oneshot and return — the sidecar knows
    // nothing about it, so we must NOT route it over stdin. Non-matching ids fall
    // through to the unchanged sidecar path below.
    {
        let mut pending = broker_approvals.lock().await;
        if let Some(tx) = pending.remove(&payload.request_id) {
            let allow = payload.decision == "allow";
            let _ = tx.send(allow);
            return Ok(claimed.event);
        }
    }
    // Route the decision back to the sidecar's canUseTool callback over stdin.
    let line = format!(
        "{}\n",
        serde_json::json!({
            "type": "permission_response",
            "requestId": payload.request_id,
            "decision": payload.decision,
            "reason": payload.reason,
            "answers": payload.answers,
            "response": payload.response,
            "remember": payload.remember,
        })
    );
    if let Err(e) = write_run_stdin(
        registry,
        &payload.run_id,
        &line,
        "run is not accepting input",
    )
    .await
    {
        crate::runs::permission::restore_pending(claimed);
        return Err(e);
    }
    Ok(claimed.event)
}

/// Queue one NDJSON line for a live run's sidecar and wait (bounded) for it to
/// be written. The registry lock is held only to clone the run's input handle.
/// A timeout never cancels the write or closes the input: the error says the
/// line is still queued (see `stdin_writer`).
pub(crate) async fn write_run_stdin(
    registry: &RunRegistry,
    run_id: &str,
    line: &str,
    not_accepting: &str,
) -> Result<(), String> {
    write_run_input(registry, run_id, line, not_accepting).await
}

async fn write_run_input(
    registry: &RunRegistry,
    run_id: &str,
    line: &str,
    not_accepting: &str,
) -> Result<(), String> {
    let input = {
        let reg = registry.lock().await;
        let handle = reg
            .get(run_id)
            .ok_or_else(|| "run not active".to_string())?;
        handle
            .stdin
            .clone()
            .ok_or_else(|| not_accepting.to_string())?
    };
    input
        .send(line.to_string(), crate::runs::stdin_writer::ACK_TIMEOUT)
        .await
}

/// Hand a freshly started run's first turn to its input writer. Never waits
/// for the write: the run is already registered (cancellable) and drained, and
/// a sidecar that doesn't read raises the input-stalled notice instead.
fn queue_first_prompt(input: Option<&SidecarInput>, first_line: Option<String>) {
    if let (Some(input), Some(line)) = (input, first_line) {
        input.note_prompt();
        // Only fails when the input is already closed (the sidecar died at
        // startup); the drain reports that run's end. Logged for diagnosis.
        if let Err(e) = input.queue(line) {
            tracing::warn!("failed to queue first prompt for sidecar: {}", e);
        }
    }
}

/// Surface a sidecar that stopped reading its input (a write blocked for long)
/// as a liveness notice with a stop action, and clear it once the write lands.
fn input_stall_hook(
    app: &AppHandle,
    run_id: &str,
    registry: &RunRegistry,
    log_path: &Path,
) -> crate::runs::stdin_writer::StallHook {
    use tauri::Emitter;
    let app = app.clone();
    let run_id = run_id.to_string();
    let registry = registry.clone();
    let log_path = log_path.to_path_buf();
    Box::new(move |stalled| {
        let topic = format!("run:attention:{}", run_id);
        let payload = if stalled {
            let message = "The session is not reading its input (a message to it has been waiting). It may be busy or stuck — stop the session if it doesn't recover.";
            let line = format!("⚠ {}", message);
            // Logged like the drain's own notices, wherever the run stands by
            // then (it may have ended, or be parked warm). While it is live the
            // line also goes out, stamped under the log lock (see
            // `append_log_record`).
            let (out_app, out_run, registry, log_path) =
                (app.clone(), run_id.clone(), registry.clone(), log_path.clone());
            tauri::async_runtime::spawn(async move {
                let record = format!("[log:warn] {}\n", line);
                let _ = append_log_record(&registry, &out_run, &log_path, &record, || {
                    let _ = out_app.emit(
                        &format!("run:output:{}", out_run),
                        serde_json::json!({
                            "run_id": out_run, "line": line, "is_stderr": false, "level": "warn",
                            "seq": crate::runs::next_emit_seq(),
                        }),
                    );
                })
                .await;
            });
            serde_json::json!({
                "run_id": run_id, "key": "input_stalled", "kind": "input_stalled",
                "message": message, "params": {}, "active": true,
            })
        } else {
            serde_json::json!({ "run_id": run_id, "key": "input_stalled", "active": false })
        };
        let _ = app.emit(&topic, payload);
    })
}

/// Permission requests a live run is still blocked on. Lets a webview listener
/// that attached (or re-attached) after the `run:permission_request` event was
/// emitted recover prompts it never received, instead of leaving the run hung.
#[tauri::command]
pub async fn list_pending_permissions(
    run_id: String,
) -> Result<Vec<crate::runs::permission::PermissionRequestEvent>, String> {
    Ok(crate::runs::permission::pending_for(&run_id)
        .into_iter()
        .map(|p| p.event)
        .collect())
}

/// Ids of every run whose sidecar is still registered (alive). The webview uses
/// it to reconcile sessions it still shows as "running" after missing their
/// `run:done` (e.g. the run ended before its listener attached).
#[tauri::command]
pub async fn list_live_runs(registry: State<'_, RunRegistry>) -> Result<Vec<String>, String> {
    Ok(registry.lock().await.keys().cloned().collect())
}

/// Every live run (any project) with its metadata and pending permission
/// prompts, plus the conductors of live workers that sit between turns
/// (`live: false`) — the Runtime Dashboard's session list.
#[tauri::command]
pub async fn list_active_runs(
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
) -> Result<Vec<crate::runs::active::ActiveRun>, String> {
    let ids: Vec<String> = registry.lock().await.keys().cloned().collect();
    let pending = crate::runs::active::pending_by_run();
    crate::runs::active::active_runs(db.inner(), &ids, &pending)
        .await
        .map_err(|e| e.to_string())
}

#[derive(Debug, Serialize)]
pub struct RunLog {
    pub content: String,
}

#[tauri::command]
pub async fn get_run_log(db: State<'_, Db>, run_id: String) -> Result<RunLog, String> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT r.project_id, r.output_path, r.engine, r.session_id, r.transcript_path,
                p.name as project_name, p.path as project_path, COALESCE(r.worktree_path, p.path) as run_cwd
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let project_id: String = row.get("project_id");
    let output_path: Option<String> = row.get("output_path");
    let engine: Option<String> = row.get("engine");
    let session_id: Option<String> = row.get("session_id");
    let transcript_path: Option<String> = row.get("transcript_path");
    let project_name: String = row.get("project_name");
    let project_path: String = row.get("project_path");
    let run_cwd: String = row.get("run_cwd");

    // Conventional log file written by start_run / resume_run drain task.
    // Prefer this over output_path because output_path may still point to the
    // input markdown when an earlier UPDATE silently failed or hasn't run yet.
    let conv_path = Path::new(&project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{}.log", run_id));

    // Both engines persist conversations to a shared transcript store the CLI /
    // VS Code extension also write. Run the same upsert core the watcher uses so
    // that, if the session was continued outside Devdy, the log AND usage are
    // refreshed (and the synced-size marker advanced) before we read. The core
    // skips live runs and no-ops when nothing changed.
    match (engine.as_deref(), session_id.as_deref()) {
        (Some("claude"), Some(sid)) => {
            let _ = crate::commands::sessions::upsert_claude_session(
                db.inner(),
                &project_id,
                &project_name,
                &project_path,
                &run_cwd,
                sid,
                false,
            )
            .await;
        }
        (Some("codex"), Some(sid)) => {
            // Prefer the cached rollout path; only walk the stores if it's gone
            // (refreshing which account stores there are first).
            if transcript_path.as_deref().is_none_or(|p| !Path::new(p).is_file()) {
                crate::commands::codex_sessions::codex_sessions_roots(db.inner()).await;
            }
            let file = transcript_path
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .or_else(|| crate::commands::codex_sessions::codex_session_file(sid));
            if let Some(file) = file {
                let _ = crate::commands::codex_sessions::upsert_codex_session_file(
                    db.inner(),
                    &project_id,
                    &project_name,
                    &project_path,
                    sid,
                    &file,
                    false,
                )
                .await;
            }
        }
        _ => {}
    }

    // Whole-file reads (logs reach tens of MB) — keep them off the async workers.
    tokio::task::spawn_blocking(move || {
        // Lossy: a log cut by a power loss may end mid-character; its torn
        // last line is skipped by the per-line parser like any non-JSON line.
        if let Ok(content) = crate::durable::read_lossy(&conv_path) {
            if !content.trim().is_empty() {
                return RunLog { content };
            }
        }
        let content = output_path
            .and_then(|p| crate::durable::read_lossy(Path::new(&p)).ok())
            .unwrap_or_default();
        RunLog { content }
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Debug, Serialize)]
pub struct RunLogPath {
    /// Absolute path of the log file backing the run, or `None` when no log file
    /// exists on disk yet (so the UI can disable the copy / view actions).
    pub path: Option<String>,
}

/// Resolve the absolute path of the log file backing a run/session, using the
/// same priority `get_run_log` reads its content from:
///   1. the conventional `.devdy/runs/<id>.log` written by start_run/resume_run,
///   2. the shared Claude/Codex transcript (`transcript_path`) for mirrored
///      sessions — falling back to the conventional session-store location when
///      the cached path is missing,
///   3. the recorded `output_path`.
/// Unlike `get_run_log` this returns the path (not the content) so the frontend
/// can copy it to the clipboard or open it in the file viewer.
#[tauri::command]
pub async fn get_run_log_path(db: State<'_, Db>, run_id: String) -> Result<RunLogPath, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    Ok(RunLogPath {
        path: resolve_log_source(&row, &run_id)
            .map(|(_, p)| p.to_string_lossy().into_owned()),
    })
}

// ── Log revision + paged reads ───────────────────────────────────────────────
//
// `get_run_log` returns the ENTIRE log as one JSON string. Real logs reach ~29MB
// here, and the frontend re-requested one on every window focus — read, JSON
// encode, IPC, JSON decode, full re-parse, every time. The two commands below
// replace that: `get_run_log_revision` is a cheap fingerprint so an unchanged log
// is never re-read, and `get_run_log_page` reads a bounded window of records
// instead of the whole file.

/// Which of the three candidate files is actually backing a run right now.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum LogSource {
    /// `.devdy/runs/<id>.log`, written by the run's own drain task.
    Conventional,
    /// Shared Claude/Codex transcript — also written by the CLI / IDE extension.
    Transcript,
    /// The `output_path` recorded on the run row.
    Output,
}

/// Cheap fingerprint of the file(s) backing a run's log.
///
/// Deliberately does NOT run the session upsert that `get_run_log` does: the
/// point is to answer "did anything change?" without paying for a sync. Instead
/// the SOURCE transcript is stat'd directly, so a session continued outside Devdy
/// (Claude CLI, the IDE extension) still shows up as a changed fingerprint and
/// the caller then goes through the full `get_run_log` path, upsert included.
/// Stat'ing only the conventional log would have missed exactly that case.
#[derive(Debug, Serialize)]
pub struct RunLogRevision {
    pub source: Option<LogSource>,
    pub path: Option<String>,
    pub size: u64,
    /// Nanoseconds since the epoch. Seconds resolution is not enough — a
    /// streaming run rewrites its log many times within one second.
    pub mtime_ns: i64,
    /// Set only for mirrored sessions: the upstream transcript's own stat, so a
    /// change made outside Devdy invalidates the fingerprint too.
    pub transcript_size: Option<u64>,
    pub transcript_mtime_ns: Option<i64>,
    /// Identity of the file at `path` (its inode on unix): a fresh run start
    /// replaces its log with a new file (temp + rename), so a reader holding
    /// byte offsets into the old one can tell they no longer apply.
    pub file_id: Option<u64>,
}

/// The identity of the file at `path` (see `RunLogRevision::file_id`).
fn file_id(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).ok().map(|m| m.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// `(size, mtime_ns)` for a file, or `None` when it doesn't exist.
fn stat_file(path: &Path) -> Option<(u64, i64)> {
    let md = fs::metadata(path).ok()?;
    if !md.is_file() {
        return None;
    }
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    Some((md.len(), mtime))
}

/// Row fields every log-resolving command needs.
struct RunLogRow {
    output_path: Option<String>,
    engine: Option<String>,
    session_id: Option<String>,
    transcript_path: Option<String>,
    project_path: String,
    run_cwd: String,
}

async fn fetch_run_log_row(db: &Db, run_id: &str) -> Result<RunLogRow, String> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT r.output_path, r.engine, r.session_id, r.transcript_path, p.path as project_path,
                COALESCE(r.worktree_path, p.path) as run_cwd
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(RunLogRow {
        output_path: row.get("output_path"),
        engine: row.get("engine"),
        session_id: row.get("session_id"),
        transcript_path: row.get("transcript_path"),
        project_path: row.get("project_path"),
        run_cwd: row.get("run_cwd"),
    })
}

/// The transcript this run mirrors, when it has one.
fn resolve_transcript(row: &RunLogRow) -> Option<PathBuf> {
    row.transcript_path
        .as_ref()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(
            || match (row.engine.as_deref(), row.session_id.as_deref()) {
                (Some("claude"), Some(sid)) => {
                    crate::commands::sessions::claude_sessions_dir(&row.run_cwd)
                        .map(|d| d.join(format!("{}.jsonl", sid)))
                        .filter(|p| p.is_file())
                }
                (Some("codex"), Some(sid)) => {
                    crate::commands::codex_sessions::codex_session_file(sid)
                }
                _ => None,
            },
        )
}

/// Pick the file a read should come from, in the same priority order
/// `get_run_log` uses. Unlike the old `get_run_log_path`, emptiness is checked
/// with `metadata().len()` instead of reading the whole file in — that check
/// alone used to pull ~29MB off disk just to decide which path to use.
fn resolve_log_source(row: &RunLogRow, run_id: &str) -> Option<(LogSource, PathBuf)> {
    let conv = Path::new(&row.project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{}.log", run_id));
    if fs::metadata(&conv).map(|m| m.is_file() && m.len() > 0).unwrap_or(false) {
        return Some((LogSource::Conventional, conv));
    }
    if let Some(t) = resolve_transcript(row) {
        return Some((LogSource::Transcript, t));
    }
    row.output_path
        .as_ref()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .map(|p| (LogSource::Output, p))
}

fn build_revision(row: &RunLogRow, run_id: &str) -> RunLogRevision {
    let resolved = resolve_log_source(row, run_id);
    let (source, path, size, mtime_ns) = match &resolved {
        Some((src, p)) => {
            let (size, mtime) = stat_file(p).unwrap_or((0, 0));
            (Some(*src), Some(p.to_string_lossy().into_owned()), size, mtime)
        }
        None => (None, None, 0, 0),
    };
    // Always stat the upstream transcript, even when the conventional log won
    // the resolution: it is the file that can change behind our back.
    let (transcript_size, transcript_mtime_ns) = match resolve_transcript(row) {
        Some(t) => match stat_file(&t) {
            Some((s, m)) => (Some(s), Some(m)),
            None => (None, None),
        },
        None => (None, None),
    };
    let file_id = resolved.as_ref().and_then(|(_, p)| file_id(p));
    RunLogRevision {
        source,
        path,
        size,
        mtime_ns,
        transcript_size,
        transcript_mtime_ns,
        file_id,
    }
}

#[tauri::command]
pub async fn get_run_log_revision(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunLogRevision, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Stats (and a possible transcript lookup) are blocking file I/O.
    tokio::task::spawn_blocking(move || build_revision(&row, &run_id))
        .await
        .map_err(|e| e.to_string())
}

/// One window of log records, newest-last.
#[derive(Debug, Serialize)]
pub struct RunLogPage {
    /// Complete lines, oldest first. Never a partial record.
    pub records: Vec<String>,
    /// Byte offset the first returned record starts at. Pass it back as `before`
    /// to fetch the window immediately older than this one.
    pub cursor: u64,
    /// True when there is older content before `cursor`.
    pub has_more: bool,
    /// The run's `system` init line, when the window doesn't already start at the
    /// top of the file. The parser needs it for the model id (which drives the
    /// context-window limit) — that line lives at the very start of the log and
    /// would otherwise be invisible to a tail window.
    pub preamble: Option<String>,
    pub revision: RunLogRevision,
}

/// How far into the file to look for the `system` init line.
const PREAMBLE_SCAN_BYTES: u64 = 256 * 1024;

/// Find the run's `system` init record near the start of the file.
pub(crate) fn read_preamble(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut buf = vec![0u8; PREAMBLE_SCAN_BYTES as usize];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    let text = String::from_utf8_lossy(&buf);
    let mut first_json: Option<String> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with("[stderr]") || line.starts_with("[log:") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if ty == "system" {
            return Some(line.to_string());
        }
        if first_json.is_none() {
            first_json = Some(line.to_string());
        }
    }
    // No system line in the scanned prefix — the first JSON record at least keeps
    // the parser's "this really is a stream log" check satisfied.
    first_json
}

/// Walk backwards from `before`, collecting whole records.
///
/// Returns `(records oldest-first, byte offset the first record starts at)`.
///
/// `max_bytes` is a soft cap, not a window size: a single record can legitimately
/// exceed it (a user turn carrying a pasted image is raw base64 and routinely
/// runs to megabytes), so the walk always yields at least one complete record
/// before the cap can stop it. Reading a fixed number of trailing bytes would
/// have sliced such a record in half.
fn read_records_backwards(
    path: &Path,
    before: u64,
    max_records: usize,
    max_bytes: u64,
) -> std::io::Result<(Vec<String>, u64)> {
    use std::io::{Read, Seek, SeekFrom};

    let mut f = fs::File::open(path)?;
    let len = f.metadata()?.len();
    let end = before.min(len);
    if end == 0 || max_records == 0 {
        return Ok((Vec::new(), 0));
    }

    const CHUNK: u64 = 64 * 1024;
    let mut region_start = end;
    // Chunks newest-first, joined once at the end: prepending each chunk to one
    // buffer (and recounting it) would copy a multi-MB record quadratically.
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut region_len: u64 = 0;
    let mut newlines: usize = 0;
    // The region always ends at `end`, so its last byte is fixed by the first chunk.
    let mut trailing: usize = 0;

    loop {
        let next_start = region_start.saturating_sub(CHUNK);
        let read_len = (region_start - next_start) as usize;
        if read_len == 0 {
            break;
        }
        let mut chunk = vec![0u8; read_len];
        f.seek(SeekFrom::Start(next_start))?;
        f.read_exact(&mut chunk)?;
        if chunks.is_empty() {
            trailing = usize::from(chunk.last().is_some_and(|b| *b != b'\n'));
        }
        newlines += chunk.iter().filter(|b| **b == b'\n').count();
        region_len += read_len as u64;
        chunks.push(chunk);
        region_start = next_start;

        if region_start == 0 {
            break;
        }

        // How many WHOLE records the region currently holds. Every '\n'
        // terminates one, but while the region starts mid-file the first of them
        // closes a record whose head we never read — that one gets discarded, so
        // it must not be counted. Bytes after the final '\n' are a whole record
        // too (the file's last line, when it isn't newline-terminated).
        let complete = newlines.saturating_sub(1) + trailing;

        if complete >= max_records {
            break;
        }
        // Soft byte cap — only allowed to stop the walk once at least one whole
        // record is in hand. Without that condition a record longer than the cap
        // would end the walk with nothing to return, and paging could never get
        // past it.
        if region_len >= max_bytes && complete >= 1 {
            break;
        }
    }
    chunks.reverse();
    let buf = chunks.concat();

    // Record starts within `buf`. When the region begins mid-file, byte 0 is the
    // tail of a record whose head we never read — skip it.
    let mut starts: Vec<usize> = Vec::new();
    if region_start == 0 {
        starts.push(0);
    }
    for (i, b) in buf.iter().enumerate() {
        if *b == b'\n' {
            starts.push(i + 1);
        }
    }

    let mut segs: Vec<(usize, usize)> = Vec::new();
    for (i, s) in starts.iter().enumerate() {
        // Each record ends just before the next record's start (i.e. at its
        // newline); the final one runs to the end of the region.
        let e = starts.get(i + 1).map(|n| n - 1).unwrap_or(buf.len());
        if e > *s {
            segs.push((*s, e));
        }
    }
    if segs.is_empty() {
        return Ok((Vec::new(), region_start));
    }
    let take_from = segs.len().saturating_sub(max_records);
    let kept = &segs[take_from..];
    let cursor = region_start + kept[0].0 as u64;
    let records = kept
        .iter()
        .map(|(s, e)| {
            String::from_utf8_lossy(&buf[*s..*e])
                .trim_end_matches('\r')
                .to_string()
        })
        .collect();
    Ok((records, cursor))
}

/// Forward sibling of `read_records_backwards`: whole records starting AT `after`
/// (a record boundary — a cursor from a previous read) reading toward EOF.
/// Returns the records and the byte offset just past the last one, which the
/// next forward read resumes from.
fn read_records_forward(
    path: &Path,
    after: u64,
    until: Option<u64>,
    max_records: usize,
    max_bytes: u64,
) -> std::io::Result<(Vec<String>, u64)> {
    use std::io::{Read, Seek, SeekFrom};

    let mut f = fs::File::open(path)?;
    // `until` cuts the file short: what follows is read as if not there yet.
    let file_len = f.metadata()?.len();
    let len = until.map_or(file_len, |u| u.min(file_len));
    let start = after.min(len);
    if start >= len || max_records == 0 {
        return Ok((Vec::new(), len));
    }
    f.seek(SeekFrom::Start(start))?;
    let mut f = f.take(len - start);

    const CHUNK: usize = 64 * 1024;
    let mut chunk = vec![0u8; CHUNK];
    let mut buf: Vec<u8> = Vec::new();
    let mut records: Vec<String> = Vec::new();
    // Bytes of COMPLETE records consumed (newline included), so the cursor lands
    // on the next record's first byte.
    let mut consumed: u64 = 0;
    let mut done = false;

    while !done {
        let n = f.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            consumed += line.len() as u64;
            let s = String::from_utf8_lossy(&line[..line.len() - 1])
                .trim_end_matches('\r')
                .to_string();
            if !s.is_empty() {
                records.push(s);
            }
            if records.len() >= max_records || (consumed >= max_bytes && !records.is_empty()) {
                done = true;
                break;
            }
        }
    }
    // The file's final record isn't newline-terminated — include it if there's
    // still room (and we didn't already stop on a limit).
    if !done && records.len() < max_records && !buf.is_empty() {
        let s = String::from_utf8_lossy(&buf)
            .trim_end_matches('\r')
            .to_string();
        if !s.is_empty() {
            consumed += buf.len() as u64;
            records.push(s);
        }
    }

    Ok((records, start + consumed))
}

/// Read a bounded window of a run's log instead of the whole file.
///
/// `before = None` means "the newest records". To page backwards, pass the
/// previous response's `cursor`.
///
/// Note this does NOT run the session upsert `get_run_log` does. Callers page
/// through a log they already decided to read; the decision of whether upstream
/// needs re-syncing belongs to the revision check.
#[tauri::command]
pub async fn get_run_log_page(
    db: State<'_, Db>,
    run_id: String,
    before: Option<u64>,
    limit: Option<usize>,
) -> Result<RunLogPage, String> {
    const DEFAULT_LIMIT: usize = 80;
    const MAX_LIMIT: usize = 500;
    const MAX_BYTES: u64 = 4 * 1024 * 1024;

    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Blocking file reads: off the async workers (like `get_run_tool_records`).
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(path) = revision.path.as_ref().map(PathBuf::from) else {
            return Ok(RunLogPage {
                records: Vec::new(),
                cursor: 0,
                has_more: false,
                preamble: None,
                revision,
            });
        };

        let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let before = before.unwrap_or(revision.size);
        let (records, cursor) = read_records_backwards(&path, before, limit, MAX_BYTES)
            .map_err(|e| format!("read log: {}", e))?;
        let has_more = cursor > 0;
        let preamble = if has_more { read_preamble(&path) } else { None };

        Ok(RunLogPage {
            records,
            cursor,
            has_more,
            preamble,
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// One window of log records reading FORWARD from `after` (a cursor from an
/// earlier read), newest last. With `until`, only records ending by that byte
/// offset are read (a live viewer catching up to an `attach_run_log` point),
/// and `has_more` says whether any remain before it. Backs appending as the reader scrolls down past
/// the loaded window and the "jump to an old prompt" path, which loads a fresh
/// window starting at the prompt's byte offset instead of paging from the tail.
#[tauri::command]
pub async fn get_run_log_forward(
    db: State<'_, Db>,
    run_id: String,
    after: u64,
    until: Option<u64>,
    limit: Option<usize>,
) -> Result<RunLogPage, String> {
    const DEFAULT_LIMIT: usize = 120;
    const MAX_LIMIT: usize = 500;
    const MAX_BYTES: u64 = 4 * 1024 * 1024;

    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Blocking file reads: off the async workers (like `get_run_tool_records`).
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(path) = revision.path.as_ref().map(PathBuf::from) else {
            return Ok(RunLogPage {
                records: Vec::new(),
                cursor: after,
                has_more: false,
                preamble: None,
                revision,
            });
        };

        let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let (records, cursor) = read_records_forward(&path, after, until, limit, MAX_BYTES)
            .map_err(|e| format!("read log: {}", e))?;
        // `cursor` is the offset past the last record; anything beyond it is older
        // content still on disk. The preamble (model id) is only needed by a tail
        // window that can't see the top of the file — a forward window above it will
        // already carry `system.init`, and a mid-file jump is seeded by the caller.
        let has_more = cursor < until.map_or(revision.size, |u| u.min(revision.size));

        Ok(RunLogPage {
            records,
            cursor,
            has_more,
            preamble: None,
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Where a viewer of a run picks up its transcript (see `attach_run_log`).
#[derive(Debug, Serialize)]
pub struct RunAttach {
    /// False when the run isn't live (finished, or never started): read it from
    /// disk; no live event will follow.
    pub live: bool,
    /// Live only: every `run:events` / `run:output` of the run stamped `seq` or
    /// lower is covered by the log up to `end`; apply only what comes later.
    pub seq: Option<u64>,
    pub end: Option<u64>,
    /// Live only: the newest records of the run's own log before `end`.
    pub page: Option<RunLogPage>,
}

impl RunAttach {
    fn not_live() -> Self {
        RunAttach { live: false, seq: None, end: None, page: None }
    }
}

/// How long to wait on a drain's answer to a sync before checking the run is
/// still the same live turn.
const ATTACH_SYNC_SLICE: std::time::Duration = std::time::Duration::from_secs(2);
/// Slices a live, unchanged turn may take to answer. The drain answers between
/// two lines, and handling one may wait on the DB (up to its 5s busy timeout).
const ATTACH_SYNC_SLICES: u32 = 4;

/// Sync with a live run's drain (see `runs::RunCtl::Sync`). None only when the
/// run isn't live: not registered, or its drain is gone (control channel
/// closed). A drain that is live but slow to answer is an error — the caller
/// may try again — never "not live". So is a log that can't be written, once
/// a second sync failed too.
async fn sync_live_run(
    registry: &RunRegistry,
    run_id: &str,
    slice: std::time::Duration,
) -> Result<Option<crate::runs::SyncPoint>, String> {
    let mut write_failed = false;
    let mut slices = 0;
    // Each ask follows a turn that ended or was replaced, or a failed write:
    // bounded so a run flapping between turns can't keep this going.
    for _ in 0..8 {
        // Looked up per ask: a resume that took over meanwhile has its own drain.
        let Some((generation, ctl)) = registry.lock().await.get(run_id).map(|h| (h.generation, h.ctl.clone()))
        else {
            return Ok(None);
        };
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        if ctl.is_none_or(|ctl| ctl.send(crate::runs::RunCtl::Sync(reply)).is_err()) {
            return Ok(None);
        }
        loop {
            match tokio::time::timeout(slice, &mut answer).await {
                Ok(Ok(Ok(point))) => return Ok(Some(point)),
                Ok(Ok(Err(e))) if write_failed => return Err(e),
                Ok(Ok(Err(_))) => {
                    write_failed = true;
                    break;
                }
                // Dropped unanswered: that drain is gone. Look again.
                Ok(Err(_)) => break,
                Err(_) => {
                    let same = registry.lock().await.get(run_id).map(|h| h.generation) == Some(generation);
                    if !same {
                        break;
                    }
                    slices += 1;
                    if slices >= ATTACH_SYNC_SLICES {
                        return Err("run is busy; try again".to_string());
                    }
                }
            }
        }
    }
    Err("run is busy; try again".to_string())
}

/// A tail page of a log file read before `end`.
fn log_page_before(path: &Path, end: u64, limit: usize, revision: RunLogRevision) -> Result<RunLogPage, String> {
    const MAX_BYTES: u64 = 4 * 1024 * 1024;
    let (records, cursor) =
        read_records_backwards(path, end, limit, MAX_BYTES).map_err(|e| format!("read log: {}", e))?;
    let has_more = cursor > 0;
    let preamble = if has_more { read_preamble(path) } else { None };
    Ok(RunLogPage { records, cursor, has_more, preamble, revision })
}

/// Start following a run that is on screen: makes the drain emit what it holds
/// and persist its log, then returns the newest records of that log up to the
/// sync point. A viewer listens to the run's events first, then calls this,
/// shows the page and applies only the events stamped after `seq`.
///
/// Reads the run's own log (the one its drain writes), never the shared
/// transcript a finished run may fall back to: the offsets must be the drain's.
#[tauri::command]
pub async fn attach_run_log(
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    limit: Option<usize>,
) -> Result<RunAttach, String> {
    const DEFAULT_LIMIT: usize = 80;
    const MAX_LIMIT: usize = 500;
    let Some(point) = sync_live_run(registry.inner(), &run_id, ATTACH_SYNC_SLICE).await? else {
        return Ok(RunAttach::not_live());
    };
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let page = tokio::task::spawn_blocking(move || {
        let mut revision = build_revision(&row, &run_id);
        if let Some((size, mtime)) = stat_file(&point.path) {
            revision.source = Some(LogSource::Conventional);
            revision.path = Some(point.path.to_string_lossy().into_owned());
            revision.size = size;
            revision.mtime_ns = mtime;
            revision.file_id = file_id(&point.path);
        }
        log_page_before(&point.path, point.end, limit, revision)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(RunAttach { live: true, seq: Some(point.seq), end: Some(point.end), page: Some(page) })
}

/// Mask credentials an error message may carry (a failed clone or push echoes
/// its remote URL): the password of URL userinfo (and a token-looking user
/// alone, as in `https://<token>@host`), `x-access-token:` / `oauth2:` style
/// prefixes, secret query parameters, bearer tokens, and GitHub / GitLab /
/// Slack / Anthropic / AWS key strings. Plain usernames (`ssh://git@host`),
/// paths and ordinary words are left alone.
fn scrub_credentials(text: &str) -> String {
    use regex::{Captures, Regex};
    use std::sync::LazyLock;
    static URL_USER_PASS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)([^/\s@:]+):[^/\s@]+@").expect("valid regex"));
    static URL_USER_ONLY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)([^/\s@:]+)@").expect("valid regex"));
    static PREFIXED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(x-access-token|oauth2|gitlab-ci-token|x-token-auth):[^@\s/]+@").expect("valid regex")
    });
    static QUERY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)([?&](?:access_token|refresh_token|token|password|passwd|secret|api_key|apikey|key)=)[^&\s#]+")
            .expect("valid regex")
    });
    static BEARER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(bearer)\s+[A-Za-z0-9._~+/=-]{16,}").expect("valid regex"));
    static TOKEN_WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(token)\s+([A-Za-z0-9_.-]{20,})").expect("valid regex"));
    static KEYS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|glpat-[A-Za-z0-9_-]{16,}",
            r"|xox[abposr]-[A-Za-z0-9-]{10,}|sk-ant-[A-Za-z0-9_-]{16,}|(?:AKIA|ASIA)[0-9A-Z]{16})\b",
        ))
        .expect("valid regex")
    });
    // The user part is a credential too when it looks like a token
    // (`https://<token>@host`, `https://<token>:x-oauth-basic@host`).
    let token_like = |user: &str| {
        user.len() >= 20 && user.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let out = URL_USER_PASS.replace_all(text, |c: &Captures| {
        let user = if token_like(&c[2]) { "***" } else { &c[2] };
        format!("{}{}:***@", &c[1], user)
    });
    let out = URL_USER_ONLY.replace_all(&out, |c: &Captures| {
        if token_like(&c[2]) { format!("{}***@", &c[1]) } else { c[0].to_string() }
    });
    let out = PREFIXED.replace_all(&out, "${1}:***@");
    let out = QUERY.replace_all(&out, "${1}***");
    let out = BEARER.replace_all(&out, "${1} ***");
    // `token <word>` only when the word mixes letters and digits like a key
    // does (dots and dashes allowed: JWTs, prefixed keys).
    let out = TOKEN_WORD.replace_all(&out, |c: &Captures| {
        // Sentence punctuation after it is not part of it.
        let w = c[2].trim_end_matches(['.', '-']);
        if w.len() >= 20 && w.bytes().any(|b| b.is_ascii_digit()) && w.bytes().any(|b| b.is_ascii_alphabetic()) {
            format!("{} ***{}", &c[1], &c[2][w.len()..])
        } else {
            c[0].to_string()
        }
    });
    KEYS.replace_all(&out, "***").into_owned()
}

/// A transcript line for something only the UI knew about (a failed
/// permission answer, a send that failed), as `(record, line)`: the record for
/// the log, and the line as shown live — one line, credentials masked, so both
/// read the same. `error` reads back as an error entry, like the drain's
/// `[stderr]` lines; other levels as a diagnostic `[log:<level>]`.
fn local_log_record(level: &str, text: &str) -> Result<(String, String), String> {
    let line = scrub_credentials(&text.replace("\r\n", " ").replace(['\n', '\r'], " "));
    let record = match level {
        "error" => format!("[stderr] {}\n", line),
        "warn" | "info" | "debug" => format!("[log:{}] {}\n", level, line),
        _ => return Err(format!("unknown log level: {}", level)),
    };
    Ok((record, line))
}

/// Write `record` to `run_id`'s log (`log_path`): while the run is live, into
/// its drain's pending tail — then `on_live` runs with that tail still locked,
/// so a live emit is stamped on the same side of a drain sync as the line —
/// else onto the end of the file. Returns whether the run was live.
///
/// Under the handover gate: a turn registers (`register_spawned`) and ends
/// (unregister + the drain's last flush) under it, so the run can't go live or
/// finish while this decides, and a line for an idle run never lands under a
/// turn's flusher (whose base is read once it is registered).
async fn append_log_record(
    registry: &RunRegistry,
    run_id: &str,
    log_path: &Path,
    record: &str,
    on_live: impl FnOnce(),
) -> Result<bool, String> {
    let _gate = crate::runs::handover_gate().lock().await;
    let live = registry.lock().await.get(run_id).map(|h| h.log_buf.clone());
    if let Some(buf) = live {
        let mut buf = buf.lock().await;
        buf.push_str(record);
        on_live();
        return Ok(true);
    }
    let (path, record) = (log_path.to_path_buf(), record.to_string());
    tokio::task::spawn_blocking(move || append_record_to_file(&path, &record))
        .await
        .map_err(|e| e.to_string())??;
    Ok(false)
}

/// The run's own log (`.devdy/runs/<id>.log` in its project).
fn conventional_log_path(row: &RunLogRow, run_id: &str) -> PathBuf {
    Path::new(&row.project_path).join(".devdy").join("runs").join(format!("{}.log", run_id))
}

/// Append one record to a log file, on a line of its own.
fn append_record_to_file(path: &Path, record: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    // A log cut mid-line (its writer was killed) must not swallow the record.
    let lead = if size > 0 && !crate::runs::sidecar::ends_with_newline(path) { "\n" } else { "" };
    f.write_all(format!("{lead}{record}").as_bytes()).map_err(|e| e.to_string())?;
    // A one-off record of a stopped run: no later flush would fsync it.
    let _ = f.sync_data();
    Ok(())
}

/// What `append_run_log_line` did with the line.
#[derive(Debug, Serialize)]
pub struct AppendedLine {
    /// The run is live: the line went out as a stamped `run:output` too, so
    /// its viewers show it from there. Otherwise nothing streams it: a viewer
    /// shows `line` itself.
    pub live: bool,
    /// The line as logged (one line, credentials masked).
    pub line: String,
}

/// Record in the run's log a line the UI produced on its own (a failed
/// permission answer, a send that failed), so a later reader — the transcript
/// reopened, a resume — has it too. `level` is `error`, `warn`, `info` or
/// `debug`.
#[tauri::command]
pub async fn append_run_log_line(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    level: String,
    text: String,
) -> Result<AppendedLine, String> {
    use tauri::Emitter;
    let (record, line) = local_log_record(&level, &text)?;
    let path = conventional_log_path(&fetch_run_log_row(db.inner(), &run_id).await?, &run_id);
    let live = append_log_record(registry.inner(), &run_id, &path, &record, || {
        let _ = app.emit(
            &format!("run:output:{}", run_id),
            serde_json::json!({
                "run_id": run_id, "line": line, "is_stderr": level == "error", "level": level,
                "seq": crate::runs::next_emit_seq(),
            }),
        );
    })
    .await?;
    Ok(AppendedLine { live, line })
}

/// Records the "files changed" list needs, reduced to the fields it reads.
#[derive(Debug, Serialize)]
pub struct RunToolRecords {
    pub records: Vec<String>,
    pub revision: RunLogRevision,
}

/// `input` keys that can name a file. Mirrors `FILE_PATH_KEYS` plus the payload
/// keys `toolFileTargets()` inspects in `src/lib/toolFiles.ts`.
const TOOL_INPUT_KEEP_KEYS: [&str; 6] =
    ["file_path", "notebook_path", "path", "changes", "input", "patch"];

/// Scan a whole log for the tool calls that touched files, WITHOUT sending the
/// log to the frontend.
///
/// This backs the "files changed" button, which needs a count over the entire run
/// — the run viewer now only loads a window, so deriving it from what's on screen
/// would under-report. Rather than reimplementing the (engine-specific) path
/// extraction in Rust and risking it drifting from the TypeScript, this returns
/// the matching records in their original shape and lets the existing
/// `writeActionOf` / `fileTargets` logic run on them unchanged.
///
/// Safe to do generically because the log is already normalised: Codex's
/// `fileChange` / `apply_patch` items are rewritten into Claude-shaped
/// `tool_use` blocks by the Codex sidecar before they are ever written
/// (`sidecar-codex/index.mjs`), so both engines look identical here.
///
/// Each record is PRUNED to the fields the caller actually reads. That matters:
/// a `Write` tool_use carries the entire file body in `input.content`, and a
/// `tool_result` carries whole file reads — keeping those would rebuild the very
/// payload this is meant to avoid. Only `is_error` is kept from results.
#[tauri::command]
pub async fn get_run_tool_records(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunToolRecords, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Same reasoning as `get_run_user_records`: blocking scan off the async
    // workers, unchanged logs served from cache.
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(key) = ScanKey::of(&revision) else {
            return Ok(RunToolRecords {
                records: Vec::new(),
                revision,
            });
        };
        let records = cached_scan(&TOOL_SCAN_CACHE, key, scan_tool_records)?;
        Ok(RunToolRecords {
            records: (*records).clone(),
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── Whole-log scan cache ─────────────────────────────────────────────────────
//
// `get_run_tool_records` / `get_run_user_records` each scan the entire log
// (8–29MB in practice) and RunView calls both on every run switch. Results are
// cached per file, valid only while the file's `(size, mtime_ns)` — the same
// fingerprint `build_revision` reports — is unchanged, so a growing or rewritten
// log always misses. Bounded LRU so switching through many runs can't grow it.

/// How many runs' scan results each cache keeps.
const SCAN_CACHE_CAP: usize = 16;

/// The file a scan was computed from, plus the stat it is valid for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScanKey {
    path: String,
    size: u64,
    mtime_ns: i64,
}

impl ScanKey {
    fn of(rev: &RunLogRevision) -> Option<Self> {
        rev.path.as_ref().map(|p| ScanKey {
            path: p.clone(),
            size: rev.size,
            mtime_ns: rev.mtime_ns,
        })
    }
}

/// Tiny LRU: front = least recently used. At 16 entries a linear scan beats any
/// map, and one entry per path means a stale result is replaced, not duplicated.
struct ScanCache<T> {
    cap: usize,
    entries: std::collections::VecDeque<(ScanKey, Arc<T>)>,
}

impl<T> ScanCache<T> {
    const fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: std::collections::VecDeque::new(),
        }
    }

    /// Hit only when path AND stat match. A same-path entry with a stale stat is
    /// dropped on the spot.
    fn get(&mut self, key: &ScanKey) -> Option<Arc<T>> {
        let idx = self.entries.iter().position(|(k, _)| k.path == key.path)?;
        let (k, v) = self.entries.remove(idx)?;
        if k != *key {
            return None;
        }
        let hit = v.clone();
        self.entries.push_back((k, v));
        Some(hit)
    }

    fn insert(&mut self, key: ScanKey, value: Arc<T>) {
        self.entries.retain(|(k, _)| k.path != key.path);
        self.entries.push_back((key, value));
        while self.entries.len() > self.cap {
            self.entries.pop_front();
        }
    }
}

static TOOL_SCAN_CACHE: std::sync::Mutex<ScanCache<Vec<String>>> =
    std::sync::Mutex::new(ScanCache::new(SCAN_CACHE_CAP));
static USER_SCAN_CACHE: std::sync::Mutex<ScanCache<Vec<UserRecord>>> =
    std::sync::Mutex::new(ScanCache::new(SCAN_CACHE_CAP));

/// Serve `key` from `cache`, or run `scan` and remember the result. The lock is
/// NOT held across the scan, so two runs can be scanned concurrently (a
/// duplicate scan of the same file is harmless — last insert wins).
fn cached_scan<T>(
    cache: &std::sync::Mutex<ScanCache<T>>,
    key: ScanKey,
    scan: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<Arc<T>, String> {
    if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(hit);
    }
    let value = Arc::new(scan(Path::new(&key.path))?);
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, value.clone());
    Ok(value)
}

/// The whole-file half of `get_run_tool_records`.
fn scan_tool_records(path: &Path) -> Result<Vec<String>, String> {
    use std::io::{BufRead, BufReader};

    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    // Large enough that a multi-MB record (a pasted image) doesn't thrash, but
    // the reader still streams — the file is never held in memory as a whole.
    let reader = BufReader::with_capacity(256 * 1024, file);
    let mut records: Vec<String> = Vec::new();

    for line in reader.lines() {
        let Ok(line) = line else { continue };
        if let Some(reduced) = reduce_tool_record(&line) {
            records.push(reduced);
        }
    }
    Ok(records)
}

/// Prune one log line to the tool_use / tool_result fields the "files changed"
/// view reads, or `None` when it carries no tool blocks.
fn reduce_tool_record(line: &str) -> Option<String> {
    use serde_json::{json, Value};

    // Cheap substring reject before paying for a JSON parse. The vast
    // majority of records are assistant text and never match.
    if !line.contains("tool_use") && !line.contains("tool_result") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let content = v
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_array())?;

    let mut kept: Vec<Value> = Vec::new();
    for block in content {
        let btype = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match (ty, btype) {
            ("assistant", "tool_use") => {
                let mut input = serde_json::Map::new();
                if let Some(obj) = block.get("input").and_then(|i| i.as_object()) {
                    for k in TOOL_INPUT_KEEP_KEYS {
                        if let Some(v) = obj.get(k) {
                            input.insert(k.to_string(), v.clone());
                        }
                    }
                }
                kept.push(json!({
                    "type": "tool_use",
                    "id": block.get("id").cloned().unwrap_or(Value::Null),
                    "name": block.get("name").cloned().unwrap_or(Value::Null),
                    "input": Value::Object(input),
                }));
            }
            ("user", "tool_result") => {
                kept.push(json!({
                    "type": "tool_result",
                    "tool_use_id": block.get("tool_use_id").cloned().unwrap_or(Value::Null),
                    "is_error": block.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false),
                    // Deliberately empty: only `is_error` is read, and real
                    // contents are whole file reads.
                    "content": "",
                }));
            }
            _ => {}
        }
    }
    if kept.is_empty() {
        return None;
    }
    Some(json!({ "type": ty, "message": { "content": kept } }).to_string())
}

// ── Bash command history ─────────────────────────────────────────────────────

/// Tool names the Bash-history panel reads: the command itself and Claude's
/// `BashOutput` polls of a background one (Codex `commandExecution` items are
/// already rewritten to `Bash` by its sidecar).
const BASH_TOOL_NAMES: [&str; 2] = ["Bash", "BashOutput"];

/// `input` keys the Bash-history panel reads.
const BASH_INPUT_KEEP_KEYS: [&str; 5] = [
    "command",
    "description",
    "run_in_background",
    "bash_id",
    "shell_id",
];

/// Bytes of a command's output kept from each end; the middle of anything
/// longer is replaced by a marker. A build log can run to megabytes, and the
/// panel is a history, not a log viewer.
const BASH_OUTPUT_KEEP: usize = 16 * 1024;

/// Scan a whole log for the shell commands the agent ran and their output,
/// WITHOUT sending the log to the frontend. Backs the Bash-history panel for a
/// persisted run (a live one reads its in-memory entries instead).
///
/// Same shape as `get_run_tool_records` — Claude-shaped records the frontend
/// feeds through its own parser — but restricted to `Bash` / `BashOutput`, and
/// the tool_result keeps its text (capped, see `cap_middle`) plus each record's
/// `timestamp` so the panel can show start time and duration.
#[tauri::command]
pub async fn get_run_bash_records(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunUserRecords, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(key) = ScanKey::of(&revision) else {
            return Ok(RunUserRecords { records: Vec::new(), revision });
        };
        let records = cached_scan(&BASH_SCAN_CACHE, key, scan_bash_records)?;
        Ok(RunUserRecords { records: (*records).clone(), revision })
    }).await.map_err(|e| e.to_string())?
}

static BASH_SCAN_CACHE: std::sync::Mutex<ScanCache<Vec<UserRecord>>> =
    std::sync::Mutex::new(ScanCache::new(SCAN_CACHE_CAP));

fn scan_bash_records(path: &Path) -> Result<Vec<UserRecord>, String> {
    use std::io::{BufRead, BufReader};
    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut bash_ids = std::collections::HashSet::new();
    let mut records = Vec::new();
    let mut raw = Vec::new();
    let mut offset = 0u64;
    loop {
        raw.clear();
        let n = reader.read_until(b'\n', &mut raw).map_err(|e| format!("read log: {}", e))?;
        if n == 0 { break; }
        let start = offset;
        offset += n as u64;
        if let Some(json) = reduce_bash_record(&String::from_utf8_lossy(&raw), &mut bash_ids) {
            records.push(UserRecord { offset: start, json });
        }
    }
    Ok(records)
}

#[tauri::command]
pub async fn get_run_tool_result(db: State<'_, Db>, run_id: String, tool_use_id: String) -> Result<String, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let path = revision.path.ok_or("run log not found")?;
        scan_tool_result(Path::new(&path), &tool_use_id)
    }).await.map_err(|e| e.to_string())?
}

/// Where a tool result was last found: `(log path, tool_use_id, line offset)`,
/// most recent last. Re-opening the same result seeks straight to its line
/// (verified on read, so a rewritten log just falls back to the scan).
static TOOL_RESULT_OFFSETS: std::sync::Mutex<std::collections::VecDeque<(String, String, u64)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
const TOOL_RESULT_OFFSETS_CAP: usize = 64;

pub(crate) fn scan_tool_result(path: &Path, tool_use_id: &str) -> Result<String, String> {
    use std::io::{BufRead, BufReader, Seek, SeekFrom};
    let key = path.to_string_lossy().into_owned();
    let remembered = TOOL_RESULT_OFFSETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(p, id, _)| *p == key && id == tool_use_id)
        .map(|(_, _, off)| *off);
    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut raw = Vec::new();

    if let Some(off) = remembered {
        let hit = reader.seek(SeekFrom::Start(off)).is_ok()
            && reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0);
        if hit {
            if let Some(text) = tool_result_in_line(&String::from_utf8_lossy(&raw), tool_use_id) {
                return Ok(text);
            }
        }
        reader.seek(SeekFrom::Start(0)).map_err(|e| format!("read log: {}", e))?;
    }

    // The id appears verbatim in its record unless JSON had to escape it; only
    // ids made of plain characters can be matched on the raw text.
    let plain_id = !tool_use_id.is_empty()
        && tool_use_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'));
    let mut offset = 0u64;
    loop {
        raw.clear();
        let n = reader.read_until(b'\n', &mut raw).map_err(|e| format!("read log: {}", e))?;
        if n == 0 { break; }
        let start = offset;
        offset += n as u64;
        let line = String::from_utf8_lossy(&raw);
        if !line.contains("tool_result") || (plain_id && !line.contains(tool_use_id)) { continue; }
        if let Some(text) = tool_result_in_line(&line, tool_use_id) {
            let mut memo = TOOL_RESULT_OFFSETS.lock().unwrap_or_else(|e| e.into_inner());
            memo.retain(|(p, id, _)| !(*p == key && id == tool_use_id));
            memo.push_back((key, tool_use_id.to_string(), start));
            while memo.len() > TOOL_RESULT_OFFSETS_CAP {
                memo.pop_front();
            }
            return Ok(text);
        }
    }
    Err("tool result not found".to_string())
}

/// The text of `tool_use_id`'s result when `line` is the user record carrying it.
fn tool_result_in_line(line: &str, tool_use_id: &str) -> Option<String> {
    let v = serde_json::from_str::<serde_json::Value>(line.trim_end()).ok()?;
    if v.get("type").and_then(|v| v.as_str()) != Some("user") { return None; }
    v.pointer("/message/content")?
        .as_array()?
        .iter()
        .find(|block| {
            block.get("type").and_then(|v| v.as_str()) == Some("tool_result")
                && block.get("tool_use_id").and_then(|v| v.as_str()) == Some(tool_use_id)
        })
        .map(|block| tool_result_text(block.get("content")))
}

/// Keep the first and last `keep` bytes of `s` (on char boundaries), with a
/// "… N bytes omitted …" line in between when anything was cut.
fn cap_middle(s: &str, keep: usize) -> String {
    if s.len() <= keep * 2 {
        return s.to_string();
    }
    let mut head = keep;
    while !s.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = s.len() - keep;
    while !s.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n… {} bytes omitted …\n{}",
        &s[..head],
        tail - head,
        &s[tail..]
    )
}

/// A tool_result's `content` as plain text: a string as is, a block array as
/// its text blocks joined by newlines.
fn tool_result_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Prune one log line to its Bash / BashOutput tool_use blocks and the
/// tool_results answering them (tracked through `bash_ids`, since a result
/// doesn't name its tool), or `None` when it has neither.
fn reduce_bash_record(
    line: &str,
    bash_ids: &mut std::collections::HashSet<String>,
) -> Option<String> {
    use serde_json::{json, Value};

    let has_use = line.contains("\"Bash");
    let has_result = !bash_ids.is_empty() && line.contains("tool_result");
    if !has_use && !has_result {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let content = v
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_array())?;

    let mut kept: Vec<Value> = Vec::new();
    for block in content {
        let btype = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match (ty, btype) {
            ("assistant", "tool_use") => {
                let name = block.get("name").and_then(|n| n.as_str()).unwrap_or("");
                if !BASH_TOOL_NAMES.contains(&name) {
                    continue;
                }
                let id = block.get("id").and_then(|i| i.as_str()).unwrap_or("");
                if !id.is_empty() {
                    bash_ids.insert(id.to_string());
                }
                let mut input = serde_json::Map::new();
                if let Some(obj) = block.get("input").and_then(|i| i.as_object()) {
                    for k in BASH_INPUT_KEEP_KEYS {
                        if let Some(v) = obj.get(k) {
                            input.insert(k.to_string(), v.clone());
                        }
                    }
                }
                kept.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": Value::Object(input),
                }));
            }
            ("user", "tool_result") => {
                let id = block
                    .get("tool_use_id")
                    .and_then(|i| i.as_str())
                    .unwrap_or("");
                if !bash_ids.contains(id) {
                    continue;
                }
                kept.push(json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "is_error": block.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false),
                    "content": cap_middle(&tool_result_text(block.get("content")), BASH_OUTPUT_KEEP),
                    "truncated": tool_result_text(block.get("content")).len() > BASH_OUTPUT_KEEP * 2,
                    "exit_code": block.get("exit_code"),
                }));
            }
            _ => {}
        }
    }
    if kept.is_empty() {
        return None;
    }
    let mut out = json!({ "type": ty, "message": { "content": kept } });
    if let Some(ts) = v.get("timestamp") {
        out["timestamp"] = ts.clone();
    }
    Some(out.to_string())
}

/// One pruned `type: "user"` record plus the byte offset it starts at, so the
/// viewer can jump straight to it with a forward read instead of paging back.
#[derive(Debug, Clone, Serialize)]
pub struct UserRecord {
    pub offset: u64,
    pub json: String,
}

/// The `type: "user"` records of a run, pruned to just what the turn navigator
/// needs. One per record, in chronological order.
#[derive(Debug, Serialize)]
pub struct RunUserRecords {
    pub records: Vec<UserRecord>,
    pub revision: RunLogRevision,
}

/// Longest user-text kept per block. A preview only ever shows the first ~160
/// chars (see `turnLabel`), so anything beyond a small bound is dead weight.
const USER_TEXT_MAX: usize = 4000;

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// Prune a `type: "user"` record down to what the frontend turn navigator reads.
///
/// Keeps every top-level field (so `isCompactSummary` and friends still drive the
/// SAME frontend detection) but strips the message content to text + image
/// placeholders: `tool_result` blocks (the SDK's echo of tool output — often
/// whole file reads) are dropped, and an image block's multi-MB base64 payload is
/// replaced with a stub so an image-only turn still registers without shipping
/// the bytes. Returns the record re-serialised as one JSON line.
fn prune_user_record(mut v: serde_json::Value) -> String {
    use serde_json::{json, Value};
    if let Some(msg) = v.get_mut("message").and_then(|m| m.as_object_mut()) {
        if let Some(content) = msg.remove("content") {
            let pruned = match content {
                Value::String(s) => Value::String(truncate_chars(&s, USER_TEXT_MAX)),
                Value::Array(blocks) => {
                    let mut kept: Vec<Value> = Vec::new();
                    for block in &blocks {
                        match block.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                            "text" => {
                                let text = block.get("text").and_then(|t| t.as_str()).unwrap_or("");
                                kept.push(json!({
                                    "type": "text",
                                    "text": truncate_chars(text, USER_TEXT_MAX),
                                }));
                            }
                            "image" => {
                                let media = block
                                    .get("source")
                                    .and_then(|s| s.get("media_type"))
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("image/png");
                                kept.push(json!({
                                    "type": "image",
                                    "source": { "type": "base64", "media_type": media, "data": "x" },
                                }));
                            }
                            // tool_result and anything else carry no user text.
                            _ => {}
                        }
                    }
                    Value::Array(kept)
                }
                other => other,
            };
            msg.insert("content".to_string(), pruned);
        }
    }
    v.to_string()
}

/// Scan a whole log for the user's own prompts, WITHOUT sending the log to the
/// frontend. Backs the turn navigator, which must reflect every prompt in the
/// session — the run viewer only loads a tail window, so deriving the list from
/// what's on screen under-reports (a single turn spans many tool records).
///
/// Returns the pruned `type: "user"` records in their original shape so the
/// existing `parseStreamLogWindow` logic runs on them unchanged (compaction
/// summaries, slash-command messages and tool_result-only echoes are filtered
/// there, exactly as in the main view) — no risk of a Rust reimplementation
/// drifting from the TypeScript.
#[tauri::command]
pub async fn get_run_user_records(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunUserRecords, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Stat + whole-file scan are blocking and the log can be tens of MB — keep
    // them off the async workers. RunView fires this on every run switch, so an
    // unchanged log is served from `USER_SCAN_CACHE` instead of re-parsed.
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(key) = ScanKey::of(&revision) else {
            return Ok(RunUserRecords {
                records: Vec::new(),
                revision,
            });
        };
        let records = cached_scan(&USER_SCAN_CACHE, key, scan_user_records)?;
        Ok(RunUserRecords {
            records: (*records).clone(),
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The whole-file half of `get_run_user_records`.
fn scan_user_records(path: &Path) -> Result<Vec<UserRecord>, String> {
    use serde_json::Value;
    use std::io::{BufRead, BufReader};

    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut records: Vec<UserRecord> = Vec::new();

    // Track the byte offset of each line start — `read_until` keeps the raw bytes
    // (newline included) so the running total matches what the forward reader
    // seeks to.
    let mut offset: u64 = 0;
    let mut raw: Vec<u8> = Vec::new();
    loop {
        raw.clear();
        let n = reader
            .read_until(b'\n', &mut raw)
            .map_err(|e| format!("read log: {}", e))?;
        if n == 0 {
            break;
        }
        let start = offset;
        offset += n as u64;

        let line = String::from_utf8_lossy(&raw[..n]);
        let line = line.trim_end_matches('\n').trim_end_matches('\r');
        // Cheap substring reject before paying for a JSON parse.
        if !line.contains("\"user\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("user") {
            continue;
        }
        records.push(UserRecord {
            offset: start,
            json: prune_user_record(v),
        });
    }

    Ok(records)
}

/// Source-run fields needed to clone a run into a new `fetched` record.
struct ClonableRun {
    project_id: String,
    repo_id: Option<String>,
    run_type: String,
    ref_number: Option<i64>,
    /// Resolved, existing input markdown path (issue/PR details).
    resolved_input: String,
}

/// Source-run fields needed for cross-engine handoff. Unlike rerun, a handoff
/// can originate from a standalone chat session, which intentionally has no
/// input markdown file.
struct HandoffSourceRun {
    project_id: String,
    repo_id: Option<String>,
    run_type: String,
    ref_number: Option<i64>,
    input_path: Option<String>,
    engine: String,
    project_path: String,
    title: Option<String>,
}

/// Load a run and resolve its original input markdown so it can be re-run or
/// handed off to another engine without re-fetching from GitHub.
async fn load_clonable_run(db: &sqlx::SqlitePool, run_id: &str) -> Result<ClonableRun, String> {
    use sqlx::Row;

    let row = sqlx::query(
        "SELECT r.project_id, r.repo_id, r.type, r.ref_number, r.input_path, r.output_path, r.status,
                p.path as project_path
         FROM runs r
         JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let project_id: String = row.get("project_id");
    let repo_id: Option<String> = row.get("repo_id");
    let run_type: String = row.get("type");
    let ref_number: Option<i64> = row.get("ref_number");
    let stored_input: Option<String> = row.get("input_path");
    let stored_output: Option<String> = row.get("output_path");
    let status: String = row.get("status");
    let project_path: String = row.get("project_path");

    // Resolve input file: prefer stored input_path, else output_path (only valid
    // when status='fetched'), else derive from run_type+ref_number for issues.
    let resolved_input = stored_input
        .or_else(|| {
            if status == "fetched" {
                stored_output
            } else {
                None
            }
        })
        .or_else(|| {
            if run_type == "analyze_issue" {
                ref_number.map(|n| {
                    PathBuf::from(&project_path)
                        .join(".devdy")
                        .join("tasks")
                        .join(format!("issue-{}", n))
                        .join("issue.md")
                        .to_string_lossy()
                        .to_string()
                })
            } else {
                None
            }
        })
        .ok_or("Cannot locate original input file — please fetch this PR/issue again")?;

    if !Path::new(&resolved_input).exists() {
        return Err(format!(
            "Input file no longer exists: {} — please fetch again",
            resolved_input
        ));
    }

    Ok(ClonableRun {
        project_id,
        repo_id,
        run_type,
        ref_number,
        resolved_input,
    })
}

/// Load a run for cross-engine handoff. Free-form session runs have no input
/// file, so keep their input nullable; issue/PR runs still resolve and validate
/// their cached markdown because `start_run` needs it.
async fn load_handoff_source_run(
    db: &sqlx::SqlitePool,
    run_id: &str,
) -> Result<HandoffSourceRun, String> {
    use sqlx::Row;

    let row = sqlx::query(
        "SELECT r.project_id, r.repo_id, r.type, r.ref_number, r.input_path, r.output_path, r.engine, r.status,
                r.title, p.path as project_path
         FROM runs r
         JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let project_id: String = row.get("project_id");
    let repo_id: Option<String> = row.get("repo_id");
    let run_type: String = row.get("type");
    let ref_number: Option<i64> = row.get("ref_number");
    let stored_input: Option<String> = row.get("input_path");
    let stored_output: Option<String> = row.get("output_path");
    let status: String = row.get("status");
    let engine: String = row.get("engine");
    let project_path: String = row.get("project_path");
    let title: Option<String> = row.get("title");

    let input_path = if run_type == "session" {
        None
    } else {
        let resolved_input = stored_input
            .or_else(|| {
                if status == "fetched" {
                    stored_output
                } else {
                    None
                }
            })
            .or_else(|| {
                if run_type == "analyze_issue" {
                    ref_number.map(|n| {
                        PathBuf::from(&project_path)
                            .join(".devdy")
                            .join("tasks")
                            .join(format!("issue-{}", n))
                            .join("issue.md")
                            .to_string_lossy()
                            .to_string()
                    })
                } else {
                    None
                }
            })
            .ok_or("Cannot locate original input file — please fetch this PR/issue again")?;

        if !Path::new(&resolved_input).exists() {
            return Err(format!(
                "Input file no longer exists: {} — please fetch again",
                resolved_input
            ));
        }

        Some(resolved_input)
    };

    Ok(HandoffSourceRun {
        project_id,
        repo_id,
        run_type,
        ref_number,
        input_path,
        engine,
        project_path,
        title,
    })
}

/// Create a new run record by cloning an existing one. Reuses the original input
/// markdown file so the AI can be re-executed without re-fetching from GitHub.
/// Returns the newly created RunRecord (status='fetched'); the frontend then
/// calls start_run with the new id.
#[tauri::command]
pub async fn rerun_run(db: State<'_, Db>, run_id: String) -> Result<RunRecord, String> {
    clone_run_record(db.inner(), &run_id).await
}

/// The clone behind [`rerun_run`], shared with the Remote Control.
pub(crate) async fn clone_run_record(db: &Db, run_id: &str) -> Result<RunRecord, String> {
    let src = load_clonable_run(db, run_id).await?;
    // A rerun is a new run: it takes the Settings' default engine.
    let engine = crate::commands::settings::resolve_default_engine(db).await;

    let new_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO runs (id, project_id, repo_id, type, ref_number, status, engine, input_path, output_path, created_at)
         VALUES (?, ?, ?, ?, ?, 'fetched', ?, ?, ?, ?)",
    )
    .bind(&new_id)
    .bind(&src.project_id)
    .bind(&src.repo_id)
    .bind(&src.run_type)
    .bind(src.ref_number)
    .bind(&engine)
    .bind(&src.resolved_input)
    .bind(&src.resolved_input)
    .bind(&now)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    Ok(RunRecord {
        id: new_id,
        project_id: src.project_id,
        repo_id: src.repo_id,
        run_type: src.run_type,
        ref_number: src.ref_number,
        status: "fetched".to_string(),
        engine,
        model: None,
        model_pin: None,
        input_path: Some(src.resolved_input.clone()),
        output_path: Some(src.resolved_input),
        session_id: None,
        claude_account_id: None,
        codex_account_id: None,
        codex_account_origin: None,
        started_at: None,
        finished_at: None,
        created_at: now,
        last_activity_at: None,
        title: None,
        pinned: false,
        pin_order: 0,
        protected: false,
        role: None,
        conductor_run_id: None,
        worktree_branch: None,
        ref_title: None,
        ref_author: None,
        unread: false,
    })
}

#[derive(Debug, Serialize, Clone)]
pub struct HandoffResult {
    pub run: RunRecord,
    /// Absolute path to the written transcript file the new run should read to
    /// pick up where the previous engine left off.
    pub context_path: String,
}

/// Fork the current conversation onto another engine. Clones the source run into
/// a new `fetched` record targeting `target_engine`, and writes the prior
/// conversation transcript to a context file the new run is told to read. This
/// is a cross-engine *handoff* (Claude↔Codex) — true session resume only works
/// within Claude (see `resume_run`), so context is carried via the transcript.
#[tauri::command]
pub async fn create_handoff_run(
    db: State<'_, Db>,
    run_id: String,
    target_engine: String,
) -> Result<HandoffResult, String> {
    create_handoff_run_inner(db.inner(), run_id, target_engine).await
}

/// Inner implementation callable from outside Tauri command context (e.g. the
/// Remote Control handler).
pub async fn create_handoff_run_inner(
    db: &Db,
    run_id: String,
    target_engine: String,
) -> Result<HandoffResult, String> {
    if target_engine != "claude" && target_engine != "codex" {
        return Err(format!("Unknown engine: {target_engine}"));
    }

    let src = load_handoff_source_run(db, &run_id).await?;

    // Build the transcript from the full persisted run log — the same approach
    // used by the Remote Control handler (`remote/handoff.rs`). The frontend may
    // only hold a paged window of the conversation; reading from disk always
    // gives the complete history regardless of how much is loaded in memory.
    let log_path = crate::remote::forwarder::run_log_path(&src.project_path, &run_id);
    let transcript = tokio::task::spawn_blocking(move || {
        crate::remote::handoff::transcript_from_log(&log_path)
    })
    .await
    .unwrap_or_default();

    let new_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    // Persist the transcript next to the per-run logs so the new run can read it.
    let runs_dir = Path::new(&src.project_path).join(".devdy").join("runs");
    fs::create_dir_all(&runs_dir).map_err(|e| e.to_string())?;
    let context_path = runs_dir.join(format!("{}.context.md", new_id));
    let body = format!(
        "# Ngữ cảnh phiên trước (engine: {})\n\nĐây là toàn bộ hội thoại/diễn tiến của phiên làm việc trước. \
Đọc kỹ để nắm những gì đã làm, rồi tiếp tục công việc đang dở.\n\n---\n\n{}\n",
        src.engine, transcript
    );
    fs::write(&context_path, body).map_err(|e| e.to_string())?;
    let context_path = context_path.to_string_lossy().to_string();

    // A session on a todo that moved to another project can't go on, handed off or not.
    crate::conductor::tools::ensure_worker_in_todo_project(db, &run_id).await?;
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        // The handed-off run keeps working in the same checkout (worktree or root).
        "INSERT INTO runs (id, project_id, repo_id, type, ref_number, status, engine, input_path, output_path, created_at, title, worktree_path)
         VALUES (?, ?, ?, ?, ?, 'fetched', ?, ?, ?, ?, ?, (SELECT worktree_path FROM runs WHERE id = ?))",
    )
    .bind(&new_id)
    .bind(&src.project_id)
    .bind(&src.repo_id)
    .bind(&src.run_type)
    .bind(src.ref_number)
    .bind(&target_engine)
    .bind(src.input_path.as_deref())
    .bind(src.input_path.as_deref())
    .bind(&now)
    .bind(src.title.as_deref())
    .bind(&run_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    // It carries on the same work: a todo session stays linked to its todo (so
    // the project checks on resume still apply).
    for sql in [
        "INSERT OR IGNORE INTO todo_runs (todo_id, run_id, project_id, source, linked_at)
         SELECT todo_id, ?1, project_id, source, linked_at FROM todo_runs WHERE run_id = ?2 AND source = 'created_from_item'",
    ] {
        sqlx::query(sql)
            .bind(&new_id)
            .bind(&run_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    Ok(HandoffResult {
        run: RunRecord {
            id: new_id,
            project_id: src.project_id,
            repo_id: src.repo_id,
            run_type: src.run_type,
            ref_number: src.ref_number,
            status: "fetched".to_string(),
            engine: target_engine,
            model: None,
            model_pin: None,
            input_path: src.input_path.clone(),
            output_path: src.input_path,
            session_id: None,
            claude_account_id: None,
            codex_account_id: None,
            codex_account_origin: None,
            started_at: None,
            finished_at: None,
            created_at: now,
            last_activity_at: None,
            title: src.title,
            pinned: false,
            pin_order: 0,
            protected: false,
            role: None,
            conductor_run_id: None,
            worktree_branch: None,
            ref_title: None,
            ref_author: None,
            unread: false,
        },
        context_path,
    })
}

/// Create a standalone `session` run not tied to any GitHub issue/PR, on the
/// Settings' `default_engine`. Returns a `fetched` RunRecord; the frontend then
/// drives it via `start_run` with the user's first message as the prompt
/// (which also sets the run title).
#[tauri::command]
pub async fn create_session_run(db: State<'_, Db>, project_id: String) -> Result<RunRecord, String> {
    create_session_run_inner(db.inner(), project_id).await
}

/// `create_session_run` for callers holding a plain pool (Focus "Start with AI").
pub async fn create_session_run_inner(db: &Db, project_id: String) -> Result<RunRecord, String> {
    let engine = crate::commands::settings::resolve_default_engine(db).await;

    let new_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO runs (id, project_id, type, status, engine, created_at)
         VALUES (?, ?, 'session', 'fetched', ?, ?)",
    )
    .bind(&new_id)
    .bind(&project_id)
    .bind(&engine)
    .bind(&now)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    Ok(RunRecord {
        id: new_id,
        project_id,
        repo_id: None,
        run_type: "session".to_string(),
        ref_number: None,
        status: "fetched".to_string(),
        engine,
        model: None,
        model_pin: None,
        input_path: None,
        output_path: None,
        session_id: None,
        claude_account_id: None,
        codex_account_id: None,
        codex_account_origin: None,
        started_at: None,
        finished_at: None,
        created_at: now,
        last_activity_at: None,
        title: None,
        pinned: false,
        pin_order: 0,
        protected: false,
        role: None,
        conductor_run_id: None,
        worktree_branch: None,
        ref_title: None,
        ref_author: None,
        unread: false,
    })
}

/// Delete a run and, for a session, every worker it spawned (runs whose
/// `conductor_run_id` is this run) — each exactly like a normal run delete (DB
/// row, log, transcript, links). All-or-nothing up front: refuses, deleting
/// nothing, while the run or any of its workers is still active. When
/// `conductor` is given, the deleted runs' in-memory sessions and bearer tokens
/// are revoked too.
pub(crate) async fn delete_run_tree(
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    conductor: Option<&crate::conductor::ConductorState>,
    run_id: &str,
) -> Result<DeleteOutcome, String> {
    let worker_ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM runs WHERE conductor_run_id = ? AND id != ?")
            .bind(run_id)
            .bind(run_id)
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?;

    // All-or-nothing: validate the session AND every worker (live handle or a
    // DB status still 'running', e.g. left stuck by a crash) before deleting
    // anything, so a refusal never leaves a half-deleted tree.
    let parent_status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    let parent_status = parent_status.ok_or_else(|| "run not found".to_string())?;
    let (parent_live, worker_live) = {
        let reg = registry.lock().await;
        (
            reg.contains_key(run_id),
            worker_ids.iter().any(|w| reg.contains_key(w)),
        )
    };
    if parent_live {
        return Err("Run is still active — cancel it before deleting".to_string());
    }
    if parent_status == "running" {
        return Err("Run is still running — cancel it before deleting".to_string());
    }
    let workers_running: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM runs WHERE conductor_run_id = ? AND id != ? AND status = 'running'",
    )
    .bind(run_id)
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    if worker_live || workers_running > 0 {
        return Err(
            "A worker of this session is still running — cancel it before deleting".to_string(),
        );
    }

    let mut outcome = DeleteOutcome::default();
    for worker_id in &worker_ids {
        outcome.leftover_files.extend(delete_single_run(db, registry, worker_id).await?);
        if let Some(c) = conductor {
            c.unregister_session(worker_id);
        }
        outcome.deleted_ids.push(worker_id.clone());
    }
    outcome.leftover_files.extend(delete_single_run(db, registry, run_id).await?);
    if let Some(c) = conductor {
        c.unregister_session(run_id);
    }
    outcome.deleted_ids.push(run_id.to_string());
    outcome.deleted = outcome.deleted_ids.len() as u32;
    // Devdy Browser: revoke their gateway tokens and close their tabs.
    crate::browser::on_runs_deleted(outcome.deleted_ids.clone());
    Ok(outcome)
}

/// Drop the Remote Control audit entries of deleted runs.
pub(crate) async fn prune_run_audit(db: &sqlx::SqlitePool, run_ids: &[String]) {
    for id in run_ids {
        let _ = crate::remote::audit::delete_for_run(db, id).await;
    }
}

/// Result of [`delete_run_tree`].
#[derive(Debug, Default)]
pub(crate) struct DeleteOutcome {
    /// Runs deleted (the session plus its workers).
    pub deleted: u32,
    /// Their ids.
    pub deleted_ids: Vec<String>,
    /// Engine transcript paths that could not be removed from disk.
    pub leftover_files: Vec<String>,
}

/// [`delete_run_tree`] without in-memory token revocation (tests and callers
/// without app state).
#[cfg(test)]
pub(crate) async fn delete_run_inner(
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    run_id: &str,
) -> Result<(), String> {
    delete_run_tree(db, registry, None, run_id).await.map(|_| ())
}

/// Core logic for deleting a single run. Removes the DB row and its linked rows,
/// the per-run log file, every engine transcript of the session, and cached
/// input markdown when no sibling run still references it. Empty task folder is
/// removed. Usage rows are kept for statistics. Refuses to delete runs currently
/// in the registry. Returns the transcript paths that could not be removed.
async fn delete_single_run(
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    run_id: &str,
) -> Result<Vec<String>, String> {
    use sqlx::Row;

    {
        let reg = registry.lock().await;
        if reg.contains_key(run_id) {
            return Err("Run is still active — cancel it before deleting".to_string());
        }
    }
    // A warm process of a finished turn goes with the run.
    crate::runs::warm::release(run_id);

    let row = sqlx::query(
        "SELECT r.status, r.input_path, r.project_id, r.session_id, r.engine, r.transcript_path, p.path as project_path,
                COALESCE(r.worktree_path, p.path) as run_cwd
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let status: String = row.get("status");
    if status == "running" {
        return Err("Run is still running — cancel it before deleting".to_string());
    }
    let input_path: Option<String> = row.get("input_path");
    let project_path: String = row.get("project_path");
    let run_cwd: String = row.get("run_cwd");
    let project_id: String = row.get("project_id");
    let session_id: Option<String> = row.get("session_id");
    let engine: String = row.get("engine");
    let transcript_path: Option<String> = row.get("transcript_path");

    sqlx::query("DELETE FROM runs WHERE id = ?")
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;

    // Every top-level run owns a conductor session row (events cascade). Drop it
    // so a deleted run is not re-registered on every startup.
    let _ = sqlx::query("DELETE FROM conductor_sessions WHERE id = ?")
        .bind(run_id)
        .execute(db)
        .await;

    // Slack threads linked to this session (no FK to runs in this DB).
    let _ = crate::slack_threads::run_links::delete_for_run(db, run_id).await;
    let _ = crate::item_links::delete_for_run(db, run_id).await;

    // Tombstone the session so the reconcile/watcher can't re-import it from the
    // still-present shared transcript on the next launch. Only session runs are
    // mirrored, so only they can come back — but recording any run with a
    // session_id is harmless and future-proof.
    if let Some(sid) = session_id.as_deref() {
        let _ = sqlx::query(
            "INSERT OR IGNORE INTO deleted_sessions (project_id, session_id, engine, deleted_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&project_id)
        .bind(sid)
        .bind(&engine)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await;
    }

    // Usage rows are an independent ledger: keep them, just flag that their
    // originating run no longer exists (so the UI can't link back to it).
    let _ = sqlx::query("UPDATE run_usage SET deleted_run = 1 WHERE run_id = ?")
        .bind(run_id)
        .execute(db)
        .await;
    crate::runs::model_usage::clear_baseline(db, run_id).await;

    let runs_dir = Path::new(&project_path).join(".devdy").join("runs");
    let _ = fs::remove_file(runs_dir.join(format!("{}.log", run_id)));
    let _ = fs::remove_dir_all(runs_dir.join(run_id));

    // Also delete every engine transcript of the session — in every Claude
    // account store (a switched account holds its own copy) plus subagent data —
    // so the session can't be re-mirrored back into history and disappears from
    // the CLI/VS Code resume list too. The tombstone above still guards the
    // window in case a file can't be removed; those are reported to the caller.
    let mut leftover = Vec::new();
    if let Some(sid) = session_id.as_deref() {
        let claude_dirs = if engine == "claude" {
            crate::commands::sessions::claude_sessions_dirs(db, &run_cwd).await
        } else {
            Vec::new()
        };
        // Every Codex rollout store (the global one and each account's).
        let codex_roots: Vec<PathBuf> = if engine == "codex" {
            crate::commands::codex_sessions::codex_sessions_roots(db)
                .await
                .into_iter()
                .map(|(_, root)| root)
                .collect()
        } else {
            Vec::new()
        };
        let targets = engine_transcript_targets(
            &engine,
            sid,
            transcript_path.as_deref(),
            &claude_dirs,
            &codex_roots,
        );
        leftover = remove_paths(&targets);
    }

    if let Some(path) = input_path.as_deref() {
        let still_referenced: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE input_path = ? OR output_path = ?")
                .bind(path)
                .bind(path)
                .fetch_one(db)
                .await
                .map_err(|e| e.to_string())?;
        if still_referenced == 0 {
            let file = Path::new(path);
            let _ = fs::remove_file(file);
            if let Some(parent) = file.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }

    Ok(leftover)
}

/// Session ids come from the CLI but are joined into paths that are removed
/// recursively, so anything other than a plain id is refused.
fn is_plain_session_id(sid: &str) -> bool {
    !sid.is_empty()
        && sid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Everything on disk holding a session's engine transcript. Claude: the cached
/// `transcript_path`, plus `<sid>.jsonl` and the `<sid>/` folder (subagent
/// transcripts, tool results) in every account store in `claude_dirs`. Codex:
/// the cached path plus the thread's rollout and its subagent/fork rollouts.
fn engine_transcript_targets(
    engine: &str,
    session_id: &str,
    transcript_path: Option<&str>,
    claude_dirs: &[PathBuf],
    codex_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = transcript_path.map(PathBuf::from).into_iter().collect();
    if !is_plain_session_id(session_id) {
        return targets;
    }
    match engine {
        "claude" => {
            for dir in claude_dirs {
                targets.push(dir.join(format!("{session_id}.jsonl")));
                targets.push(dir.join(session_id));
            }
        }
        "codex" => {
            for root in codex_roots {
                targets.extend(crate::commands::codex_sessions::codex_thread_files(
                    root, session_id,
                ));
            }
        }
        _ => {}
    }
    targets.sort();
    targets.dedup();
    targets
}

/// Remove each path (file or directory tree) that exists, returning the ones
/// that could not be removed.
fn remove_paths(paths: &[PathBuf]) -> Vec<String> {
    let mut failed = Vec::new();
    for path in paths {
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        let res = if meta.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        if res.is_err() {
            failed.push(path.to_string_lossy().into_owned());
        }
    }
    failed
}

/// Delete a run together with everything belonging to it (see
/// [`delete_single_run`]). Running runs are refused — cancel first. Returns the
/// transcript paths that could not be removed, so the UI can warn about them.
#[tauri::command]
pub async fn delete_run(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
) -> Result<Vec<String>, String> {
    let conductor = app.try_state::<crate::conductor::ConductorState>();
    let outcome = delete_run_tree(
        db.inner(),
        registry.inner(),
        conductor.as_ref().map(|c| c.inner()),
        &run_id,
    )
    .await?;
    prune_run_audit(db.inner(), &outcome.deleted_ids).await;
    crate::slack_threads::emit_all_changed(&app);
    crate::item_links::emit_changed(&app, None);
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(outcome.leftover_files)
}

/// Rename a run's title (shown in the History list). An empty/whitespace title
/// clears it back to NULL, letting the UI fall back to its derived label.
#[tauri::command]
pub async fn rename_run(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    title: String,
) -> Result<(), String> {
    let trimmed = title.trim();
    let value: Option<&str> = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    };
    sqlx::query("UPDATE runs SET title = ? WHERE id = ?")
        .bind(value)
        .bind(&run_id)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

fn global_claude_transcript_path(project_path: &str, session_id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".claude")
            .join("projects")
            .join(crate::commands::sessions::encode_project_dir(project_path))
            .join(format!("{session_id}.jsonl")),
    )
}

fn claude_transcript_path_for_account(
    config_dir: Option<&str>,
    project_path: &str,
    session_id: &str,
) -> Option<PathBuf> {
    match config_dir.map(str::trim).filter(|v| !v.is_empty()) {
        Some(dir) => Some(
            Path::new(dir)
                .join("projects")
                .join(crate::commands::sessions::encode_project_dir(project_path))
                .join(format!("{session_id}.jsonl")),
        ),
        None => global_claude_transcript_path(project_path, session_id),
    }
}

async fn find_existing_claude_transcript(
    db: &Db,
    project_path: &str,
    session_id: &str,
    transcript_path: Option<&str>,
) -> Option<PathBuf> {
    if let Some(path) = transcript_path.map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(path);
    }

    for dir in crate::commands::sessions::claude_sessions_dirs(db, project_path).await {
        let candidate = dir.join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Ensure a resumed Claude session is present in the target account profile.
/// Claude Code stores transcript history under the active `CLAUDE_CONFIG_DIR`;
/// copying the known transcript lets a finished run continue under another
/// account instead of failing because the new profile has never seen that
/// session id.
async fn mirror_claude_transcript_for_account(
    db: &Db,
    project_path: &str,
    session_id: &str,
    transcript_path: Option<&str>,
    target_config_dir: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let Some(dest) =
        claude_transcript_path_for_account(target_config_dir, project_path, session_id)
    else {
        return Ok(None);
    };
    // The target profile may already hold an older copy (the run used this
    // account before and continued elsewhere since). The run's recorded
    // transcript is the live one, so refresh the copy when it is newer —
    // resuming the stale copy would silently drop the later turns.
    if dest.is_file() {
        if let Some(live) = transcript_path.map(PathBuf::from).filter(|p| p.is_file()) {
            if live != dest && is_newer_file(&live, &dest) {
                copy_transcript_off_thread(live, dest.clone(), "refresh").await?;
            }
        }
        return Ok(Some(dest));
    }

    let Some(src) =
        find_existing_claude_transcript(db, project_path, session_id, transcript_path).await
    else {
        return Ok(None);
    };
    if src == dest {
        return Ok(Some(dest));
    }
    copy_transcript_off_thread(src, dest.clone(), "copy").await?;
    Ok(Some(dest))
}

/// Copy a transcript (often tens of MB) on the blocking pool, creating the
/// destination's directory first. `verb` names the operation in the error.
async fn copy_transcript_off_thread(src: PathBuf, dest: PathBuf, verb: &'static str) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(&src, &dest).map(|_| ()).map_err(|e| {
            format!(
                "Failed to {verb} Claude transcript from {} to {}: {e}",
                src.display(),
                dest.display()
            )
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `a` was modified strictly after `b` (false when either mtime is unreadable).
fn is_newer_file(a: &Path, b: &Path) -> bool {
    let mtime = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    match (mtime(a), mtime(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Framing appended when a resume has to start a fresh session in an existing run.
fn fresh_session_context_note(log_path: &str) -> String {
    format!(
        "This session continues earlier work whose conversation is not loaded (the engine was switched or the old transcript is gone). \
The previous turns are recorded as stream-json in {log_path} — read it if you need that context before continuing."
    )
}

/// Pin a model on a run (or unpin it with `None` / blank / "default"). The
/// pin must belong to the run's engine; it applies from the run's next spawn
/// (start / resume / follow-up), so a running run may be pinned too — the live
/// sidecar keeps the model it started with. Every window and the controller
/// hear of it through `run:meta:<run_id>`.
#[tauri::command]
pub async fn set_run_model_pin(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    model: Option<String>,
) -> Result<(), String> {
    let pin = set_run_model_pin_inner(db.inner(), &run_id, model).await?;
    crate::remote::publish_model_pin(&app, db.inner(), &run_id, pin).await;
    Ok(())
}

/// Normalize a requested pin: blank and "default" mean "follow Settings".
pub(crate) fn normalize_model_pin(model: Option<String>) -> Option<String> {
    model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"))
}

/// The body of [`set_run_model_pin`] (shared with the conductor and Remote
/// Control). Returns the stored pin.
pub async fn set_run_model_pin_inner(
    db: &Db,
    run_id: &str,
    model: Option<String>,
) -> Result<Option<String>, String> {
    let model = normalize_model_pin(model);
    let engine: Option<String> = sqlx::query_scalar("SELECT engine FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Run not found".to_string())?;
    if let Some(m) = &model {
        let engine = engine.as_deref().unwrap_or("");
        if engine_of_model(m).is_some_and(|e| e != engine) {
            return Err(format!("Model {m} does not belong to {engine}"));
        }
    }
    sqlx::query("UPDATE runs SET model_pin = ? WHERE id = ?")
        .bind(&model)
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(model)
}

/// The body of [`set_run_engine`] (shared with Remote Control). Returns the
/// resulting `model_pin` after the operation (None when the engine changed and
/// the pin was cleared; the original pin when the engine is unchanged).
///
/// - `"engine_locked"`: run is not 'fetched', has a session_id, has a
///   conductor_run_id (worker), or is currently being launched.
/// - `"invalid_engine"`: engine is not `"claude"` or `"codex"`.
/// - `None`/`""` → the Settings `default_engine`.
pub async fn set_run_engine_inner(db: &Db, run_id: &str, engine: Option<String>) -> Result<Option<String>, String> {
    use sqlx::Row;

    // Fast-path guard: a launch has claimed the run but hasn't yet flipped
    // status to 'running'. The conditional UPDATE below is the definitive gate.
    if crate::runs::is_launching(run_id) {
        return Err("engine_locked".to_string());
    }

    let row = sqlx::query(
        "SELECT engine, status, session_id, conductor_run_id, model_pin FROM runs WHERE id = ?",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Run not found".to_string())?;

    let status: String = row.get("status");
    let session_id: Option<String> = row.get("session_id");
    let conductor_run_id: Option<String> = row.get("conductor_run_id");

    // Workers are owned by their conductor; engine switching is locked for them.
    if status != "fetched" || session_id.is_some() || conductor_run_id.is_some() {
        return Err("engine_locked".to_string());
    }

    let target_engine = match engine {
        None => crate::commands::settings::resolve_default_engine(db).await,
        Some(ref e) if e.trim().is_empty() => crate::commands::settings::resolve_default_engine(db).await,
        Some(ref e) => {
            let e = e.trim().to_string();
            if e != "claude" && e != "codex" {
                return Err("invalid_engine".to_string());
            }
            e
        }
    };

    let current_engine: String = row.get("engine");
    let current_pin: Option<String> = row.get("model_pin");

    if target_engine != current_engine {
        // Atomically guard against the race with start_run_inner: status must
        // still be 'fetched', there must be no session, and the run must not be
        // a worker. rows_affected == 0 means a concurrent launch won the race.
        let res = sqlx::query(
            "UPDATE runs SET engine = ?, model_pin = NULL \
             WHERE id = ? AND status = 'fetched' AND session_id IS NULL AND conductor_run_id IS NULL",
        )
        .bind(&target_engine)
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
        if res.rows_affected() == 0 {
            return Err("engine_locked".to_string());
        }
        Ok(None) // pin cleared
    } else {
        Ok(current_pin) // pin preserved; no DB write needed
    }
}

/// Switch the engine of a not-yet-started session run. Only allowed when the
/// run's status is 'fetched' and it has no session_id (no conversation yet).
/// Every window and the controller hear of the change through
/// `run:meta:<run_id>`.
#[tauri::command]
pub async fn set_run_engine(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    engine: Option<String>,
) -> Result<(), String> {
    let pin = set_run_engine_inner(db.inner(), &run_id, engine).await?;
    crate::remote::publish_model_pin(&app, db.inner(), &run_id, pin).await;
    Ok(())
}

/// A run's engine, the model its next spawn uses (pin, else the Settings model
/// for its engine; `None` = the engine's own default) and its pin.
pub async fn effective_run_model(
    db: &Db,
    run_id: &str,
) -> Option<(String, Option<String>, Option<String>)> {
    use sqlx::Row;
    let row = sqlx::query("SELECT engine, model_pin FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .ok()??;
    let engine: String = row.get("engine");
    let pin: Option<String> = row.get("model_pin");
    let key = if engine == "codex" { "codex_model" } else { "claude_model" };
    let default_model: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let model = resolve_model_for_engine(&engine, pin.clone(), default_model);
    Some((engine, model, pin))
}

/// Pin or unpin `run_id` in the DB. A new pin joins the end of its project's
/// pinned group (`pin_order` = max + 1); re-pinning a pinned run keeps its
/// place; unpinning clears the order. Returns the rows touched (0 = no run).
/// Shared by the desktop command and the Remote Control `run_set_pinned`.
pub async fn set_run_pinned_db(db: &Db, run_id: &str, pinned: bool) -> Result<u64, sqlx::Error> {
    let sql = if pinned {
        "UPDATE runs SET pinned = 1, pin_order = CASE WHEN pinned != 0 AND pin_order > 0 THEN pin_order ELSE (
             SELECT COALESCE(MAX(r2.pin_order), 0) + 1 FROM runs r2
             WHERE r2.pinned != 0 AND r2.project_id IS runs.project_id AND r2.id != runs.id
         ) END
         WHERE id = ?"
    } else {
        "UPDATE runs SET pinned = 0, pin_order = 0 WHERE id = ?"
    };
    Ok(sqlx::query(sql).bind(run_id).execute(db).await?.rows_affected())
}

/// Pin or unpin a run so it sorts to the top of the History list.
#[tauri::command]
pub async fn set_run_pinned(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    pinned: bool,
) -> Result<(), String> {
    set_run_pinned_db(db.inner(), &run_id, pinned)
        .await
        .map_err(|e| e.to_string())?;
    // The phone's run browser follows the desktop's pinned-first order.
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

/// Set the manual order of `project_id`'s pinned group: `run_ids` become pinned
/// at positions 1..n (an unpinned id dropped into the group is pinned there).
/// Pinned runs of the project left out of `run_ids` keep their pin and move
/// after the listed ones, in their old order.
pub async fn reorder_pinned_runs_db(db: &Db, project_id: &str, run_ids: &[String]) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let others: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM runs WHERE project_id = ? AND pinned != 0 ORDER BY pin_order ASC, id ASC",
    )
    .bind(project_id)
    .fetch_all(&mut *tx)
    .await?;
    let order = run_ids
        .iter()
        .chain(others.iter().filter(|id| !run_ids.contains(id)));
    for (i, id) in order.enumerate() {
        sqlx::query("UPDATE runs SET pinned = 1, pin_order = ? WHERE id = ? AND project_id = ?")
            .bind(i as i64 + 1)
            .bind(id)
            .bind(project_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// Reorder (drag-and-drop) the pinned sessions of a project's History list.
#[tauri::command]
pub async fn reorder_pinned_runs(
    app: AppHandle,
    db: State<'_, Db>,
    project_id: String,
    run_ids: Vec<String>,
) -> Result<(), String> {
    reorder_pinned_runs_db(db.inner(), &project_id, &run_ids)
        .await
        .map_err(|e| e.to_string())?;
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

/// Protect or unprotect a run so "Clear all" skips it during a bulk cleanup.
#[tauri::command]
pub async fn set_run_protected(
    db: State<'_, Db>,
    run_id: String,
    protected: bool,
) -> Result<(), String> {
    sqlx::query("UPDATE runs SET protected = ? WHERE id = ?")
        .bind(if protected { 1 } else { 0 })
        .bind(&run_id)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Bulk delete all non-running, non-protected runs for a project. Returns the
/// number deleted. Protected runs are kept so an important session survives, and
/// protection cascades: a worker whose conductor is protected is kept too (users
/// can still delete such a worker individually via `delete_run`).
#[tauri::command]
pub async fn delete_all_runs(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    project_id: String,
) -> Result<u32, String> {
    delete_all_runs_inner(&app, db.inner(), registry.inner(), &project_id).await
}

/// [`delete_all_runs`] for callers holding the pool (Remote Control's `runs_clear_all`).
pub async fn delete_all_runs_inner(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    project_id: &str,
) -> Result<u32, String> {
    use sqlx::Row;

    let rows = sqlx::query(
        "SELECT id FROM runs r \
         WHERE r.project_id = ? AND r.status != 'running' AND r.protected = 0 \
         AND NOT EXISTS ( \
             SELECT 1 FROM runs c WHERE c.id = r.conductor_run_id AND c.protected = 1 \
         )",
    )
        .bind(project_id)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;

    let conductor = app.try_state::<crate::conductor::ConductorState>();
    let mut deleted = 0u32;
    for row in &rows {
        let id: String = row.get("id");
        // A worker already removed with its session simply fails to load here.
        if let Ok(outcome) = delete_run_tree(
            db,
            registry,
            conductor.as_ref().map(|c| c.inner()),
            &id,
        )
        .await
        {
            deleted += outcome.deleted;
            prune_run_audit(db, &outcome.deleted_ids).await;
            for path in outcome.leftover_files {
                eprintln!("[delete_all_runs] could not remove transcript {path}");
            }
        }
    }
    if deleted > 0 {
        crate::slack_threads::emit_all_changed(app);
        crate::item_links::emit_changed(app, None);
        crate::remote::live_lists::emit_runs_changed(app);
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn read_run_input(db: State<'_, Db>, run_id: String) -> Result<String, String> {
    use sqlx::Row;
    let row = sqlx::query("SELECT input_path FROM runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    let path: Option<String> = row.get("input_path");
    // Standalone session runs have no input markdown — return empty so the UI
    // simply shows no Content tab rather than an error.
    let Some(path) = path else {
        return Ok(String::new());
    };
    fs::read_to_string(&path).map_err(|e| format!("read {}: {}", path, e))
}

/// The account columns `resume_run_with`'s `mark_running` sets: the Claude
/// account, or the Codex account and its thread origin (they are the same: a
/// Codex thread resumes on the account that holds it).
fn resume_account_columns(engine: &str) -> &'static str {
    match engine {
        "claude" => ", claude_account_id = ?",
        "codex" => ", codex_account_id = ?, codex_account_origin = ?",
        _ => "",
    }
}

/// Bind the placeholders of [`resume_account_columns`].
fn bind_account<'q>(
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    engine: &str,
    account_id: &'q Option<String>,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>> {
    match engine {
        "claude" => q.bind(account_id),
        "codex" => q.bind(account_id).bind(account_id),
        _ => q,
    }
}

/// The Codex account a resume of a thread runs on. `thread/resume` only finds
/// a thread in the rollout store of the `CODEX_HOME` it runs under (verified on
/// codex 0.177: another home answers "no rollout found for thread id"), and a
/// copied rollout would replay another account's encrypted reasoning, so a
/// thread always resumes on the account it was created under (`origin`), never
/// on whatever is default now:
/// - `origin` set → that account; if it was removed since, the thread went with
///   its home → `codex_account_missing`.
/// - `origin` unset → the global `~/.codex`, unless the rollout lives in a
///   managed account's store (a session imported from it) → that account.
async fn resume_codex_account(
    db: &Db,
    origin: Option<&str>,
    session_id: Option<&str>,
) -> Result<Option<crate::commands::codex_accounts::CodexRuntimeAccount>, String> {
    use crate::commands::codex_accounts as accounts;
    if let Some(id) = origin.map(str::trim).filter(|s| !s.is_empty()) {
        return match accounts::resolve_runtime_account(db, Some(id)).await {
            Err(e) if accounts::account_error_code(&e).as_deref() == Some(accounts::ERR_NOT_FOUND) => {
                Err(accounts::account_error(
                    accounts::ERR_ACCOUNT_MISSING,
                    "This session ran on a Codex account that has been removed, so its conversation can't be \
                     resumed. Start a new session instead.",
                ))
            }
            other => other,
        };
    }
    // Refreshes the account stores the lookup below walks.
    crate::commands::codex_sessions::codex_sessions_roots(db).await;
    let imported_from = session_id
        .and_then(crate::commands::codex_sessions::codex_session_file)
        .and_then(|file| crate::commands::codex_sessions::codex_account_for_rollout(&file));
    match imported_from {
        Some(id) => accounts::resolve_runtime_account(db, Some(&id)).await,
        None => Ok(None),
    }
}

/// Resume a previously completed Claude run by spawning `claude --resume <session_id>`.
/// Only valid for runs where the engine is `claude` and a session id was captured
/// from the original run's `system.init` event.
#[tauri::command]
pub async fn resume_run(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    permission_mode_override: Option<String>,
    override_budget: Option<bool>,
) -> Result<(), String> {
    resume_run_with(
        app,
        db,
        registry,
        run_id,
        permission_mode_override,
        override_budget,
        true,
    )
    .await
}

/// [`resume_run`] with control over whether the resume counts as user activity.
/// The Conductor passes `stamp_activity = false` when it resumes a worker or
/// wakes itself, so agent-driven turns don't reorder History.
///
/// Every resume path (composer, Remote Control, a conductor's session_send or
/// wake, recovery) goes through here, so taking up an `interrupted` run tells
/// the recovery list it changed (`runs:interrupted_changed`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn resume_run_with(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    permission_mode_override: Option<String>,
    override_budget: Option<bool>,
    stamp_activity: bool,
) -> Result<(), String> {
    let prior = sqlx::query_as::<_, (String, Option<String>)>("SELECT status, finished_at FROM runs WHERE id = ?")
        .bind(&run_id)
        .fetch_optional(db.inner())
        .await
        .ok()
        .flatten();
    let interrupted_at = prior.filter(|(status, _)| status == crate::runs::recovery::INTERRUPTED).map(|(_, at)| at);
    let was_interrupted = interrupted_at.is_some();
    let result = resume_run_body(
        app.clone(),
        db,
        registry,
        run_id.clone(),
        permission_mode_override,
        override_budget,
        stamp_activity,
    )
    .await;
    if result.is_ok() && was_interrupted {
        // Its next message (recovery's, or the user's) carries what its
        // workers did meanwhile.
        crate::runs::recovery::note_resumed_from_interrupted(&run_id, interrupted_at.flatten());
        crate::runs::recovery::notify_changed(&app);
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn resume_run_body(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    permission_mode_override: Option<String>,
    override_budget: Option<bool>,
    stamp_activity: bool,
) -> Result<(), String> {
    use sqlx::Row;

    // Every resume path (desktop, Remote Control, a conductor's session_send):
    // a session working on a todo that moved to another project stops here.
    crate::conductor::tools::ensure_worker_in_todo_project(db.inner(), &run_id).await?;

    let row = sqlx::query(
        "SELECT r.engine, r.status, r.session_id, r.transcript_path, r.project_id, r.model_pin, p.path as project_path,
                COALESCE(r.worktree_path, p.path) as run_cwd, r.codex_account_origin
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let engine: String = row.get("engine");
    let status: String = row.get("status");
    let session_id: Option<String> = row.get("session_id");
    let transcript_path: Option<String> = row.get("transcript_path");
    let project_id: String = row.get("project_id");
    let model_pin: Option<String> = row.get("model_pin");
    let project_path: String = row.get("project_path");
    let run_cwd: String = row.get("run_cwd");
    let codex_origin: Option<String> = row.get("codex_account_origin");
    require_worktree(&project_path, &run_cwd)?;

    // A Codex thread resumes only on its own account (see `resume_codex_account`).
    let codex_account = if engine == "codex" {
        resume_codex_account(db.inner(), codex_origin.as_deref(), session_id.as_deref()).await?
    } else {
        None
    };
    if let Some(account) = &codex_account {
        crate::commands::codex_accounts::ensure_runtime_login(db.inner(), account).await?;
    }

    // Resume runs on the current default account (Settings / auto-balance),
    // whatever account the run used before; only with no managed account at all
    // does it stay on the global `~/.claude`. The transcript is mirrored into
    // that profile below, so switching profiles keeps the conversation.
    let claude_account = if engine == "claude" {
        crate::commands::claude_accounts::default_runtime_account(db.inner()).await?
    } else {
        None
    };

    // Same budget guardrail as start_run — resuming a finished run starts a new
    // turn and consumes tokens, so it must be gated too. Checked against the
    // account the resume will actually run under.
    crate::commands::stats::enforce_budget(
        db.inner(),
        &engine,
        claude_account
            .as_ref()
            .map(|a| a.id.as_str())
            .or(codex_account.as_ref().map(|a| a.id.as_str())),
        override_budget.unwrap_or(false),
    )
    .await?;

    if engine != "claude" && engine != "codex" {
        return Err("Only Claude and Codex runs can be resumed".to_string());
    }
    if status == "running" {
        return Err("Run is already active".to_string());
    }
    let session_id = session_id
        .ok_or_else(|| "This run has no captured session id — cannot resume".to_string())?;

    // Refuse if the run is live or another launch of it is under way, before any
    // per-run resource keyed by its id is set up (see `start_run_inner`).
    let claim = crate::runs::claim_run(registry.inner(), &run_id)
        .await
        .ok_or_else(|| format!("{RUN_ALREADY_ACTIVE} (another launch of it is under way)"))?;

    // A resumed top-level run is (or becomes) a conductor: re-inject its
    // `conductor` MCP server + framing on BOTH engines — neither the Claude SDK
    // nor Codex keeps an appended system prompt across a resume. Workers get None.
    let cst = app.try_state::<crate::conductor::ConductorState>();
    let crate::conductor::commands::ResumeFraming {
        launch: conductor_launch,
        mut framing,
        seeded: framing_seeded,
    } = crate::conductor::commands::resume_framing(db.inner(), cst.as_ref().map(|c| c.inner()), &run_id)
        .await?;

    // Load engine settings (path, extra_args, default permission mode).
    let settings_rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db.inner())
        .await
        .map_err(|e| e.to_string())?;

    let mut sidecar_path = String::new();
    let mut codex_sidecar_path = String::new();
    let mut claude_model = String::new();
    let mut codex_model = String::new();
    let mut default_permission_mode = "default".to_string();
    for row in &settings_rows {
        let key: String = row.get("key");
        let value: String = row.get("value");
        match key.as_str() {
            "sidecar_path" => sidecar_path = value,
            "codex_sidecar_path" => codex_sidecar_path = value,
            "claude_model" => claude_model = value,
            "codex_model" => codex_model = value,
            "default_permission_mode" => default_permission_mode = value,
            _ => {}
        }
    }

    let engine_default_model = if engine == "codex" {
        codex_model
    } else {
        claude_model
    };
    let model = resolve_model_for_engine(&engine, model_pin, engine_default_model);

    let permission_mode = permission_mode_override
        .filter(|v| is_valid_permission_mode(v))
        .unwrap_or_else(|| {
            if is_valid_permission_mode(&default_permission_mode) {
                default_permission_mode
            } else {
                "default".to_string()
            }
        });

    let runs_dir = Path::new(&project_path).join(".devdy").join("runs");
    fs::create_dir_all(&runs_dir).map_err(|e| e.to_string())?;
    let log_path = runs_dir.join(format!("{}.log", run_id));

    // The CLI transcript behind `session_id` can be gone (e.g. the Stats screen's
    // storage cleanup wiped ~/.claude/projects or ~/.codex/sessions). Resuming a
    // missing session hard-fails in the CLI ("No conversation found"), so start a
    // fresh session in the same run instead; the earlier context is lost.
    let (transcript_available, mirrored_transcript) = if engine == "codex" {
        // Only the store of the account the thread resumes on counts.
        let roots: Vec<PathBuf> = crate::commands::codex_sessions::sessions_root_of(
            codex_account.as_ref().map(|a| a.codex_home.as_path()),
        )
        .into_iter()
        .collect();
        (crate::commands::codex_sessions::codex_session_file_in(&roots, &session_id).is_some(), None)
    } else {
        let mirrored = mirror_claude_transcript_for_account(
            db.inner(),
            &run_cwd,
            &session_id,
            transcript_path.as_deref(),
            claude_account.as_ref().map(|a| a.config_dir.as_str()),
        )
        .await?;
        (mirrored.is_some(), mirrored)
    };
    // A fresh session (engine switched, or the transcript was cleaned up) starts
    // without the earlier turns; point it at this run's log so it can catch up —
    // the same "read the previous conversation" idea as the composer's handoff.
    if !transcript_available && log_path.is_file() {
        let note = fresh_session_context_note(&log_path.to_string_lossy());
        framing = Some(match framing {
            Some(f) => format!("{f}\n\n{note}"),
            None => note,
        });
    }
    // The resumed CLI appends to the copy inside the resolved profile; point the
    // run at it so transcript readers follow the live file, not the old one.
    if let Some(path) = mirrored_transcript
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|p| transcript_path.as_deref() != Some(p.as_str()))
    {
        let _ = sqlx::query(
            "UPDATE runs SET transcript_path = ?, transcript_synced_size = NULL WHERE id = ?",
        )
        .bind(&path)
        .bind(&run_id)
        .execute(db.inner())
        .await;
    }

    // Mark running; finished_at cleared so the UI reflects the active state.
    // Resuming is the clearest signal of "I'm working on this one again", so it
    // also stamps last_activity_at and floats the session to the top of History.
    // A fresh fallback session also drops the stale transcript pointer.
    // An agent-driven resume (stamp_activity = false) instead pins
    // last_activity_at to the run's current sort key — the old row values, since
    // SQLite evaluates SET expressions against them — so overwriting started_at /
    // finished_at here can't move it either.
    let started_at = chrono::Utc::now().to_rfc3339();
    let activity = if stamp_activity {
        "?"
    } else {
        "COALESCE(last_activity_at, finished_at, started_at, created_at, ?)"
    };
    // Run by `register_spawned` once the sidecar is spawned, as a compare-and-set
    // (a last guard; the launch claim already keeps resumes from racing).
    // A resume also records the account it runs on (display / stats).
    let account = resume_account_columns(&engine);
    let mark_running = if transcript_available {
        format!(
            "UPDATE runs SET status = 'running', model = ?{account}, started_at = ?, finished_at = NULL, last_activity_at = {activity} \
             WHERE id = ? AND status != 'running'"
        )
    } else {
        format!(
            "UPDATE runs SET status = 'running', model = ?{account}, started_at = ?, finished_at = NULL, last_activity_at = {activity}, \
             transcript_path = NULL, transcript_synced_size = NULL, framing_seeded = 0 WHERE id = ? AND status != 'running'"
        )
    };
    let account_id = if engine == "codex" {
        codex_account.as_ref().map(|a| a.id.clone())
    } else {
        claude_account.as_ref().map(|a| a.id.clone())
    };

    // Managed node + engine. Resolved before the warm check: a warm process
    // runs on the version it was spawned with, and the warm key (node / engine
    // paths name the version) only matches while that is still the pinned one.
    let launch = if engine == "codex" {
        resolve_sidecar(&app, Engine::Codex, &codex_sidecar_path)?
    } else {
        resolve_sidecar(&app, Engine::Claude, &sidecar_path)?
    };
    let node_bin = launch.node_bin();
    let engine_path = launch.engine.bin.to_string_lossy().into_owned();

    // The process config, resolved once for both the warm check and the spawn.
    // Re-inject the project's MCP servers on resume: a resumed run spawns a
    // FRESH sidecar/query whose first prompt arrives via send_user_message
    // WITHOUT options, so (unlike start_run) MCP would otherwise be lost. A
    // resumed conductor keeps its `session_*` control tools: its session
    // (restored on startup for pre-restart sessions) is still registered.
    let is_conductor = conductor_launch.is_some();
    let (run_mcp, _skipped) = assemble_run_mcp(
        &app,
        db.inner(),
        &engine,
        &node_bin,
        &project_id,
        &run_cwd,
        &run_id,
        is_conductor,
    )
    .await?;
    let (usage_capture_mode, strict_mcp) = if engine == "claude" {
        (
            claude_usage_capture_mode(db.inner(), claude_account.as_ref().map(|a| a.id.as_str())).await,
            crate::commands::mcp::strict_mcp_config_enabled(db.inner()).await,
        )
    } else {
        ("", false)
    };
    let connectors =
        crate::commands::claude_connectors::run_connectors(db.inner(), &project_id, strict_mcp).await;
    if connectors.is_none() {
        crate::commands::claude_connectors::on_run_without(&app, db.inner(), &run_id).await;
    }
    if strict_mcp {
        crate::commands::claude_connectors::refresh_if_stale(&app, db.inner());
    }
    let account_context =
        crate::runs::broker::token::build_account_context(db.inner(), &project_id, Some(&run_id)).await;
    let warm_key = warm_key_for(
        &app,
        db.inner(),
        &WarmInputs {
            engine: &engine,
            model: model.as_deref(),
            permission_mode: &permission_mode,
            claude_account: claude_account.as_ref(),
            codex_account: codex_account.as_ref(),
            run_cwd: &run_cwd,
            node_bin: &node_bin,
            sidecar_script: &launch.script,
            engine_path: &engine_path,
            mcp: &run_mcp,
            framing: framing.as_deref(),
            account_context: account_context.as_deref(),
            conductor: is_conductor,
            conductor_tools_allowed: engine == "claude"
                && is_conductor
                && permission_mode != "bypassPermissions",
            strict_mcp,
            connectors: connectors.as_deref(),
            usage_capture_mode,
        },
        &run_id,
        &project_id,
    )
    .await;

    // The run's previous turn may have left its process warm (see `runs::warm`):
    // with the very same config and session, the follow-up runs on it instead of
    // a cold start. Anything else releases it first.
    if let (true, Some(key)) = (transcript_available, warm_key.as_ref()) {
        if let Some(lent) = crate::runs::warm::borrow(&run_id, key, Some(&session_id)).await {
            let generation = crate::runs::next_generation();
            let mut handles = lent.handles;
            handles.generation = generation;
            // Registered with the credential broker only while it runs a turn
            // (see `warm::borrow`). Without the broker this turn can't be
            // served: let the process go (killed with its group) and fail as a
            // cold start would.
            let Some(runs) = app.try_state::<BrokerRuns>().map(|r| r.inner().clone()) else {
                if let Some(pgid) = handles.pgid {
                    kill_process_group(pgid);
                }
                let _ = handles.child.start_kill();
                let _ = lent.go.send(None);
                return Err("credential broker not initialized".to_string());
            };
            handles.broker_run = Some(BrokerRunGuard::register(
                runs,
                run_id.clone(),
                BrokerRunCtx {
                    cwd: Some(run_cwd.clone()),
                    project_id: Some(project_id.clone()),
                },
            ));
            let mark = async {
                bind_account(sqlx::query(&mark_running).bind(&model), &engine, &account_id)
                    .bind(&started_at)
                    .bind(&started_at)
                    .bind(&run_id)
                    .execute(db.inner())
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| {
                        (r.rows_affected() > 0)
                            .then_some(())
                            .ok_or_else(|| "Run is already active".to_string())
                    })
            };
            let registered =
                register_spawned(db.inner(), registry.inner(), claim, &run_id, handles, mark).await;
            // Its drain starts the new turn, or (not registered: the process
            // was killed) just sees it out.
            let _ = lent.go.send(matches!(registered, Ok(true)).then_some(generation));
            if stamp_activity {
                crate::remote::live_lists::emit_runs_changed(&app);
            }
            return registered.map(|_| ());
        }
    }
    crate::runs::warm::release(&run_id);

    let mut cmd = launch.command();
    cmd.current_dir(&run_cwd);
    if transcript_available {
        // The sidecar resumes this session/thread on its first prompt.
        cmd.env("DEVDY_RESUME_SESSION", &session_id);
    }
    apply_mcp_tool_timeout(&mut cmd);
    // Wire the broker + shims for both Claude and Codex resumes so resumed
    // sessions get the same per-project credential treatment as fresh runs.
    let (broker, ssh_access) = wire_broker(
        &app,
        db.inner(),
        &mut cmd,
        &run_id,
        &project_id,
        &run_cwd,
    )
    .await?;
    let broker_run: Option<BrokerRunGuard> = Some(broker);
    if engine == "codex" {
        cmd.env("DEVDY_PERMISSION_MODE", &permission_mode);
        if let Some(m) = &model {
            cmd.env("DEVDY_CODEX_MODEL", m);
        }
        // The thread's own account home (no-op for the global `~/.codex`).
        apply_codex_home(&mut cmd, codex_account.as_ref().map(|a| a.codex_home.as_path()));
        // MCP servers re-injected on resume (resolved above).
        if !run_mcp.is_null() {
            cmd.env("DEVDY_CODEX_MCP", run_mcp.to_string());
        }
        // Codex ignores developerInstructions on thread/resume (verified against a
        // real Codex), so a thread never started with this framing (e.g. a legacy
        // plain session) is seeded ONCE by prepending it to the next turn's prompt.
        // The sidecar reports `_devdy_framing_seeded`, which sets
        // runs.framing_seeded so later resumes don't repeat it.
        if !transcript_available {
            // Fresh thread: the framing goes in as developer instructions, as on start.
            if let Some(framing) = &framing {
                cmd.env("DEVDY_CODEX_DEVELOPER_INSTRUCTIONS", framing);
            }
        } else if let Some(seed) =
            crate::conductor::codex_resume_seed(framing.as_deref(), framing_seeded)
        {
            cmd.env("DEVDY_CODEX_SEED_FRAMING", seed);
        }
    } else {
        cmd.env(
            "DEVDY_PERMISSION_MODE",
            sdk_permission_mode(&permission_mode),
        );
        cmd.env("DEVDY_USAGE_CAPTURE_MODE", usage_capture_mode);
        cmd.env("DEVDY_USAGE_POLL_MS", "60000");
        cmd.env("DEVDY_PARTIAL_MESSAGES", "1");
        if strict_mcp {
            cmd.env("DEVDY_STRICT_MCP", "1");
        }
        crate::commands::claude_connectors::apply_connectors_env(&mut cmd, connectors.as_deref());
        if let Some(m) = &model {
            cmd.env("DEVDY_MODEL", m);
        }
        // Re-inject MCP on resume (resolved above). The sidecar reads
        // DEVDY_MCP_SERVERS as a fallback when the first prompt carries no options.
        if !run_mcp.is_null() {
            cmd.env("DEVDY_MCP_SERVERS", run_mcp.to_string());
        }
        // Sidecar fallbacks for a resumed first prompt that carries no options:
        // the Claude SDK does not persist an appended system prompt, so the
        // framing (session framing and/or a worker's instruction) is re-sent on
        // every resume.
        if let Some(framing) = &framing {
            cmd.env("DEVDY_APPEND_SYSTEM_PROMPT", framing);
        }
        if conductor_launch.is_some() && sdk_permission_mode(&permission_mode) != "bypassPermissions" {
            cmd.env(
                "DEVDY_ALLOWED_TOOLS",
                serde_json::json!([crate::conductor::CONDUCTOR_TOOLS_ALLOW]).to_string(),
            );
        }
        // Run on the default account's profile (clears inherited auth env
        // overrides). No-op with no managed account → keeps the global profile.
        apply_claude_config_dir(&mut cmd, claude_account.as_ref().map(|a| a.config_dir.as_str()));
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    detach_sidecar_process_group(&mut cmd);
    cmd.kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn sidecar ({}): {}", node_bin, e))?;

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    // The first prompt of a resume arrives later via send_user_message (through
    // the writer); nothing writes the pipe here.
    let stdin_handle = child.stdin.take();

    let session_id_state = Arc::new(TokioMutex::new(Some(session_id.clone())));
    let log_buf = Arc::new(TokioMutex::new(String::new()));

    // Seed the buffer with a resume marker so the persisted log notes the resume
    // boundary between the original conversation and the new turns. The actual
    // follow-up text arrives via send_user_message, which kicks off the turn.
    {
        let mut buf = log_buf.lock().await;
        if transcript_available {
            buf.push_str(&format!(
                "[stderr] --- resumed session {} at {} ---\n",
                session_id, started_at
            ));
        } else {
            buf.push_str(&format!(
                "[stderr] --- transcript for session {} no longer exists; started a new session at {} (earlier context is not available to the agent) ---\n",
                session_id, started_at
            ));
        }
    }

    let generation = crate::runs::next_generation();
    let (ctl, ctl_rx) = crate::runs::control_channel();
    let mark = async {
        bind_account(sqlx::query(&mark_running).bind(&model), &engine, &account_id)
            .bind(&started_at)
            .bind(&started_at)
            .bind(&run_id)
            .execute(db.inner())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| {
                (r.rows_affected() > 0)
                    .then_some(())
                    .ok_or_else(|| "Run is already active".to_string())
            })
    };
    let registered = register_spawned(
        db.inner(),
        registry.inner(),
        claim,
        &run_id,
        RunHandles {
            generation,
            proc: crate::procs::track(
                crate::procs::ProcSpec::new(crate::procs::ProcKind::Run, "Session")
                    .run(&run_id, &project_id),
                child.id(),
            ),
            pgid: child.id(),
            child,
            stdin: stdin_handle
                .map(|w| SidecarInput::spawn(w, input_stall_hook(&app, &run_id, registry.inner(), &log_path))),
            session_id: session_id_state.clone(),
            log_buf: log_buf.clone(),
            broker_run,
            ssh_access,
            ctl: Some(ctl),
        },
        mark,
    )
    .await?;
    if stamp_activity {
        crate::remote::live_lists::emit_runs_changed(&app);
    }
    if !registered {
        return Ok(());
    }

    let db_pool = db.inner().clone();
    let registry_arc = registry.inner().clone();

    if let Some(key) = warm_key {
        crate::runs::warm::set_spawn_key(generation, key);
    }
    crate::runs::warm::set_spawn_leases(generation, launch.leases());
    tokio::spawn(drain_sidecar(
        app,
        run_id.clone(),
        run_cwd,
        stdout,
        stderr,
        db_pool,
        registry_arc,
        session_id_state,
        log_buf,
        log_path,
        true,
        generation,
        ctl_rx,
    ));

    Ok(())
}

#[cfg(test)]
mod transcript_purge_tests {
    use super::{engine_transcript_targets, remove_paths};
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn claude_purge_covers_every_account_and_subagent_folder() {
        let root = std::env::temp_dir().join(format!("devdy_purge_{}", std::process::id()));
        let global = root.join("global").join("projects").join("-proj");
        let account = root.join("acct").join("projects").join("-proj");
        for dir in [&global, &account] {
            fs::create_dir_all(dir.join("sid-1").join("subagents")).unwrap();
            fs::write(dir.join("sid-1.jsonl"), "{}").unwrap();
            fs::write(dir.join("sid-1").join("subagents").join("a.jsonl"), "{}").unwrap();
            fs::write(dir.join("other.jsonl"), "{}").unwrap();
        }

        let targets = engine_transcript_targets(
            "claude",
            "sid-1",
            None,
            &[global.clone(), account.clone()],
            &[],
        );
        assert!(remove_paths(&targets).is_empty());
        for dir in [&global, &account] {
            assert!(!dir.join("sid-1.jsonl").exists());
            assert!(!dir.join("sid-1").exists());
            // Another session in the same store is untouched.
            assert!(dir.join("other.jsonl").exists());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unsafe_session_id_only_targets_cached_path() {
        let dirs = [PathBuf::from("/tmp/x")];
        let targets =
            engine_transcript_targets("claude", "../..", Some("/tmp/x/t.jsonl"), &dirs, &[]);
        assert_eq!(targets, vec![PathBuf::from("/tmp/x/t.jsonl")]);
        assert!(engine_transcript_targets("claude", "", None, &dirs, &[]).is_empty());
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
        assert_eq!(resolve_model_for_engine("claude", Some("  ".into()), "".into()), None);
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
mod log_page_tests {
    use super::*;
    use std::io::Write;

    fn temp_log(name: &str, content: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "devdy_logpage_{}_{}_{}.log",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        p
    }

    /// Enough lines to force the backward walk across several 64KB chunks.
    fn numbered(n: usize, pad: usize) -> String {
        (0..n)
            .map(|i| format!("{}{}\n", i, "x".repeat(pad)))
            .collect()
    }

    /// A fresh start replaces the log (temp + rename): its identity changes;
    /// appending keeps it.
    #[cfg(unix)]
    #[test]
    fn a_replaced_log_has_a_new_identity() {
        let p = temp_log("ident", "a\n");
        let before = file_id(&p).unwrap();
        fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"b\n").unwrap();
        assert_eq!(file_id(&p), Some(before));
        let tmp = p.with_extension("tmp");
        fs::write(&tmp, "fresh\n").unwrap();
        fs::rename(&tmp, &p).unwrap();
        assert_ne!(file_id(&p), Some(before));
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn a_forward_read_stops_at_until() {
        let p = temp_log("until", "a\nb\nc\nd\n");
        // Up to byte 4 ("a\nb\n"): c and d are not there yet.
        let (recs, cursor) = read_records_forward(&p, 0, Some(4), 10, 1 << 20).unwrap();
        assert_eq!((recs, cursor), (vec!["a".to_string(), "b".to_string()], 4));
        let (recs, cursor) = read_records_forward(&p, 4, Some(4), 10, 1 << 20).unwrap();
        assert_eq!((recs.len(), cursor), (0, 4));
        let (recs, cursor) = read_records_forward(&p, 2, Some(100), 1, 1 << 20).unwrap();
        assert_eq!((recs, cursor), (vec!["b".to_string()], 4));
        let (recs, _) = read_records_forward(&p, 4, None, 10, 1 << 20).unwrap();
        assert_eq!(recs, vec!["c".to_string(), "d".to_string()]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn reads_the_newest_records_in_order() {
        let p = temp_log("tail", "a\nb\nc\nd\ne\n");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["d".to_string(), "e".to_string()]);
        // "d" starts after "a\nb\nc\n" = 6 bytes.
        assert_eq!(cursor, 6);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn paging_backwards_by_cursor_covers_every_record_exactly_once() {
        let p = temp_log("page", "a\nb\nc\nd\ne\n");
        let mut seen: Vec<String> = Vec::new();
        let mut before = u64::MAX;
        loop {
            let (recs, cursor) = read_records_backwards(&p, before, 2, 1 << 20).unwrap();
            if recs.is_empty() {
                break;
            }
            let mut next = recs;
            next.extend(seen);
            seen = next;
            if cursor == 0 {
                break;
            }
            before = cursor;
        }
        assert_eq!(seen, vec!["a", "b", "c", "d", "e"]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn never_returns_a_partial_record() {
        // 5000 lines of ~200 bytes forces many chunk reads; every returned record
        // must still be whole.
        let content = numbered(5000, 200);
        let p = temp_log("partial", &content);
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert_eq!(recs.len(), 80);
        assert_eq!(recs[79], format!("4999{}", "x".repeat(200)));
        assert_eq!(recs[0], format!("4920{}", "x".repeat(200)));
        // The cursor must land exactly on a record boundary.
        assert_eq!(content.as_bytes()[cursor as usize - 1], b'\n');
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn stops_at_start_of_file_without_dropping_the_first_record() {
        let p = temp_log("head", "first\nsecond\n");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert_eq!(recs, vec!["first".to_string(), "second".to_string()]);
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn returns_a_newest_record_larger_than_the_byte_cap() {
        // A pasted image arrives as one huge base64 record. When it IS the newest
        // record the cap must not stop the walk early, or the caller would get an
        // empty page and paging could never advance past it.
        let big = "z".repeat(300_000);
        let p = temp_log("big_tail", &format!("small\n{}\n", big));
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 64 * 1024).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0], "small");
        assert_eq!(recs[1].len(), big.len());
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn byte_cap_stops_early_rather_than_truncating_a_record() {
        // With a whole record already in hand the cap wins, so the oversized
        // record is left for the next page instead of being cut in half.
        let big = "z".repeat(300_000);
        let p = temp_log("big_mid", &format!("small\n{}\ntail\n", big));
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 64 * 1024).unwrap();
        assert_eq!(recs, vec!["tail".to_string()]);
        assert!(cursor > 0);

        // …and the next page picks the big record up whole.
        let (older, _) = read_records_backwards(&p, cursor, 2, 64 * 1024).unwrap();
        assert_eq!(older.last().unwrap().len(), big.len());
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn a_single_huge_record_is_read_whole() {
        // ~10MB on one line (a pasted image): many 64KB chunks, one record.
        let big = "b".repeat(10 * 1024 * 1024 + 123);
        let p = temp_log("huge_one", &format!("{}\n", big));
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].len(), big.len());
        assert_eq!(cursor, 0);

        // Same record between neighbours: under a 1MB cap it is a page of its
        // own; under a larger one it comes with its newer neighbour.
        let p2 = temp_log("huge_mid", &format!("head\n{}\ntail\n", big));
        let (recs, cursor) = read_records_backwards(&p2, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["tail".to_string()]);
        let (recs, cursor_big) = read_records_backwards(&p2, cursor, 2, 1 << 20).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0], "head");
        assert_eq!(recs[1].len(), big.len());
        assert_eq!(cursor_big, 0);
        let (recs, cursor) = read_records_backwards(&p2, u64::MAX, 2, 1 << 25).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].len(), big.len());
        assert_eq!(recs[1], "tail");
        assert_eq!(cursor, 5);
        let (older, cursor) = read_records_backwards(&p2, cursor, 80, 1 << 20).unwrap();
        assert_eq!(older, vec!["head".to_string()]);
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
        let _ = fs::remove_file(&p2);
    }

    #[test]
    fn crlf_records_lose_their_carriage_return() {
        let p = temp_log("crlf", "a\r\nb\r\nc\r\n");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["b".to_string(), "c".to_string()]);
        assert_eq!(cursor, 3);
        let (older, cursor) = read_records_backwards(&p, cursor, 2, 1 << 20).unwrap();
        assert_eq!(older, vec!["a".to_string()]);
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn newline_on_a_chunk_boundary_and_blank_lines() {
        // The newest record ends exactly where a 64KB chunk starts reading from.
        let first = "f".repeat(64 * 1024 - 1);
        let content = format!("{}\n\n{}\n", "o".repeat(1000), first);
        let p = temp_log("boundary", &content);
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 1, 1 << 20).unwrap();
        assert_eq!(recs, vec![first.clone()]);
        assert_eq!(cursor, 1002);
        // Blank lines are not records.
        let (older, cursor) = read_records_backwards(&p, cursor, 80, 1 << 20).unwrap();
        assert_eq!(older, vec!["o".repeat(1000)]);
        assert_eq!(cursor, 0);
        // `before` mid-file: the record ending at the cut is the newest one.
        let (mid, _) = read_records_backwards(&p, 1001, 80, 1 << 20).unwrap();
        assert_eq!(mid, vec!["o".repeat(1000)]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn handles_a_file_with_no_trailing_newline() {
        let p = temp_log("nonl", "a\nb\nlast-unterminated");
        let (recs, _) = read_records_backwards(&p, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["b".to_string(), "last-unterminated".to_string()]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn empty_file_yields_nothing() {
        let p = temp_log("empty", "");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert!(recs.is_empty());
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn preamble_finds_the_system_line_past_leading_noise() {
        let p = temp_log(
            "pre",
            "[stderr] starting\n[log:info] warming up\n{\"type\":\"system\",\"model\":\"claude-x\"}\n{\"type\":\"assistant\"}\n",
        );
        let pre = read_preamble(&p).unwrap();
        assert!(pre.contains("\"type\":\"system\""));
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn preamble_falls_back_to_the_first_json_record() {
        let p = temp_log("pre2", "[stderr] noise\n{\"type\":\"assistant\"}\n");
        assert_eq!(read_preamble(&p).unwrap(), "{\"type\":\"assistant\"}");
        let _ = fs::remove_file(&p);
    }
}

#[cfg(test)]
mod tool_record_tests {
    use super::*;
    use serde_json::json;

    /// The real reducer `get_run_tool_records` runs per line.
    fn reduce(line: &str) -> Option<String> {
        reduce_tool_record(line)
    }

    fn key(path: &str, size: u64, mtime_ns: i64) -> ScanKey {
        ScanKey {
            path: path.to_string(),
            size,
            mtime_ns,
        }
    }

    #[test]
    fn scan_cache_hits_only_on_identical_stat() {
        let mut c: ScanCache<u32> = ScanCache::new(4);
        c.insert(key("/a.log", 10, 1), Arc::new(1));
        assert_eq!(c.get(&key("/a.log", 10, 1)).as_deref(), Some(&1));
        // Grown or touched file → miss, and the stale entry is dropped.
        assert!(c.get(&key("/a.log", 11, 1)).is_none());
        assert!(c.get(&key("/a.log", 10, 1)).is_none());
        c.insert(key("/a.log", 10, 1), Arc::new(1));
        assert!(c.get(&key("/a.log", 10, 2)).is_none());
        assert!(c.get(&key("/b.log", 10, 1)).is_none());
    }

    #[test]
    fn scan_cache_replaces_same_path_instead_of_duplicating() {
        let mut c: ScanCache<u32> = ScanCache::new(4);
        c.insert(key("/a.log", 10, 1), Arc::new(1));
        c.insert(key("/a.log", 20, 2), Arc::new(2));
        assert_eq!(c.entries.len(), 1);
        assert_eq!(c.get(&key("/a.log", 20, 2)).as_deref(), Some(&2));
    }

    #[test]
    fn scan_cache_evicts_least_recently_used() {
        let mut c: ScanCache<u32> = ScanCache::new(2);
        c.insert(key("/a.log", 1, 1), Arc::new(1));
        c.insert(key("/b.log", 1, 1), Arc::new(2));
        // Touch /a so /b becomes the LRU entry.
        assert!(c.get(&key("/a.log", 1, 1)).is_some());
        c.insert(key("/c.log", 1, 1), Arc::new(3));
        assert_eq!(c.entries.len(), 2);
        assert!(c.get(&key("/b.log", 1, 1)).is_none());
        assert!(c.get(&key("/a.log", 1, 1)).is_some());
        assert!(c.get(&key("/c.log", 1, 1)).is_some());
    }

    #[test]
    fn cached_scan_runs_the_scan_once_per_stat() {
        let cache: std::sync::Mutex<ScanCache<u32>> = std::sync::Mutex::new(ScanCache::new(4));
        let calls = std::cell::Cell::new(0);
        let scan = |_: &Path| {
            calls.set(calls.get() + 1);
            Ok(7)
        };
        assert_eq!(*cached_scan(&cache, key("/x.log", 5, 5), scan).unwrap(), 7);
        assert_eq!(*cached_scan(&cache, key("/x.log", 5, 5), scan).unwrap(), 7);
        assert_eq!(calls.get(), 1);
        cached_scan(&cache, key("/x.log", 6, 5), scan).unwrap();
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn drops_the_file_body_but_keeps_the_path() {
        let body = "x".repeat(100_000);
        let line = json!({
            "type": "assistant",
            "message": { "content": [{
                "type": "tool_use", "id": "t1", "name": "Write",
                "input": { "file_path": "/proj/a.ts", "content": body }
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("/proj/a.ts"));
        assert!(out.contains("\"name\":\"Write\""));
        // The 100KB payload must not survive.
        assert!(out.len() < 500, "reduced record still huge: {}", out.len());
    }

    #[test]
    fn keeps_the_codex_patch_text_which_names_the_files() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{
                "type": "tool_use", "id": "t2", "name": "Edit",
                "input": { "input": "*** Update File: src/main.rs\n-a\n+b\n" }
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("*** Update File: src/main.rs"));
    }

    #[test]
    fn keeps_codex_changes_payload() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{
                "type": "tool_use", "id": "t3", "name": "Edit",
                "input": { "changes": [{ "path": "src/lib.rs", "kind": "update" }], "unified_diff": "noise" }
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("src/lib.rs"));
        assert!(!out.contains("noise"));
    }

    #[test]
    fn tool_result_keeps_only_the_error_flag() {
        let line = json!({
            "type": "user",
            "message": { "content": [{
                "type": "tool_result", "tool_use_id": "t1",
                "is_error": true, "content": "y".repeat(50_000)
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("\"is_error\":true"));
        assert!(out.contains("\"tool_use_id\":\"t1\""));
        assert!(out.len() < 300);
    }

    #[test]
    fn ignores_records_with_no_tool_blocks() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": "just talking about tool_use" }]}
        })
        .to_string();
        assert!(reduce(&line).is_none());
    }

    #[test]
    fn ignores_plain_assistant_text() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": "hello" }]}
        })
        .to_string();
        assert!(reduce(&line).is_none());
    }
}

#[cfg(test)]
mod startup_input_tests {
    use super::*;
    use std::time::{Duration, Instant};

    // Startup path: the sidecar doesn't read its stdin (stuck at startup) and the
    // first prompt is far larger than the pipe buffer (e.g. base64 images). Start
    // must still return at once with the run registered — and Stop must work.
    #[tokio::test]
    async fn large_first_prompt_to_non_reading_sidecar_never_blocks_start() {
        let mut cmd = Command::new("sleep");
        cmd.arg("30").stdin(std::process::Stdio::piped());
        crate::runs::sidecar::detach_process_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pgid = child.id().unwrap();
        let input = child
            .stdin
            .take()
            .map(|w| SidecarInput::spawn(w, Box::new(|_| {})));
        let first_line = Some(format!(
            "{{\"type\":\"prompt\",\"text\":\"{}\"}}\n",
            "x".repeat(8 * 1024 * 1024)
        ));

        // Same sequence as start_run_inner: register, then queue the first turn.
        let registry = crate::runs::new_registry();
        let started = Instant::now();
        registry.lock().await.insert(
            "r1".to_string(),
            RunHandles {
                generation: crate::runs::next_generation(),
                proc: None,
                pgid: Some(pgid),
                child,
                stdin: input.clone(),
                session_id: Arc::new(TokioMutex::new(None)),
                log_buf: Arc::new(TokioMutex::new(String::new())),
                broker_run: None,
                ssh_access: None,
                ctl: None,
            },
        );
        queue_first_prompt(input.as_ref(), first_line);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "start must not wait on the pipe"
        );
        assert!(registry.lock().await.contains_key("r1"));

        // Stop works while the first prompt is still stuck in the pipe.
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE runs (id TEXT PRIMARY KEY, status TEXT, finished_at TEXT, last_activity_at TEXT)")
            .execute(&db)
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            cancel_run_inner(&registry, &db, "r1", true),
        )
        .await
        .expect("cancel must not block on the stuck write")
        .unwrap();
        assert!(!registry.lock().await.contains_key("r1"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !crate::runs::sidecar::kill_process_group(pgid),
            "the sidecar group was killed"
        );
    }
}

#[cfg(test)]
mod launch_cancel_tests {
    use super::*;
    use std::time::Duration;

    // Stop pressed while a launch is between its claim and its registration:
    // the cancel finds no live run, but the launch must still not start it.
    #[tokio::test]
    async fn a_cancel_during_launch_is_not_lost() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE runs (id TEXT PRIMARY KEY, status TEXT, finished_at TEXT, last_activity_at TEXT, \
             engine TEXT, model TEXT, claude_account_id TEXT, codex_account_id TEXT, codex_account_origin TEXT, \
             started_at TEXT, framing_seeded INTEGER)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO runs (id, status) VALUES ('lc1', 'fetched')")
            .execute(&db)
            .await
            .unwrap();
        let registry = crate::runs::new_registry();

        let claim = crate::runs::claim_run(&registry, "lc1").await.unwrap();
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        crate::runs::sidecar::detach_process_group(&mut cmd);
        let child = cmd.spawn().unwrap();
        let pgid = child.id().unwrap();

        cancel_run_inner(&registry, &db, "lc1", true).await.unwrap();

        let registered = register_spawned(
            &db,
            &registry,
            claim,
            "lc1",
            RunHandles {
                generation: crate::runs::next_generation(),
                proc: None,
                pgid: Some(pgid),
                child,
                stdin: None,
                session_id: Arc::new(TokioMutex::new(None)),
                log_buf: Arc::new(TokioMutex::new(String::new())),
                broker_run: None,
                ssh_access: None,
                ctl: None,
            },
            mark_start_running(&db, "lc1", "claude", &None, &None, &None),
        )
        .await
        .unwrap();
        assert!(!registered, "the cancelled launch must not register");
        assert!(registry.lock().await.is_empty());
        let status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = 'lc1'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(status, "cancelled");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !crate::runs::sidecar::kill_process_group(pgid),
            "the launched sidecar was killed"
        );
        // The id is free again for a later start.
        assert!(crate::runs::claim_run(&registry, "lc1").await.is_some());
    }
}

#[cfg(test)]
mod mark_start_running_tests {
    use super::*;

    #[tokio::test]
    async fn records_each_engines_account_only_for_that_engine() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE runs (id TEXT PRIMARY KEY, status TEXT, last_activity_at TEXT, engine TEXT, \
             model TEXT, claude_account_id TEXT, codex_account_id TEXT, codex_account_origin TEXT, \
             started_at TEXT, framing_seeded INTEGER)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, status, claude_account_id, codex_account_id, codex_account_origin) \
             VALUES ('c', 'fetched', 'old', 'cx-old', 'cx-old'), ('x', 'fetched', 'old', 'cx-old', 'cx-old')",
        )
        .execute(&db)
        .await
        .unwrap();
        mark_start_running(&db, "c", "claude", &None, &Some("acc".into()), &Some("cx-ignored".into()))
            .await
            .unwrap();
        mark_start_running(&db, "x", "codex", &None, &None, &Some("cx-new".into())).await.unwrap();
        let col = |id: &'static str, col: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, Option<String>>(&format!("SELECT {col} FROM runs WHERE id = ?"))
                    .bind(id)
                    .fetch_one(&db)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(col("c", "claude_account_id").await.as_deref(), Some("acc"));
        assert_eq!(col("c", "codex_account_id").await.as_deref(), Some("cx-old"));
        assert_eq!(col("x", "claude_account_id").await.as_deref(), Some("old"));
        // A Codex start is a new thread: its account is also its origin.
        assert_eq!(col("x", "codex_account_id").await.as_deref(), Some("cx-new"));
        assert_eq!(col("x", "codex_account_origin").await.as_deref(), Some("cx-new"));
    }
}

#[cfg(test)]
mod run_seen_tests {
    use super::*;

    async fn seen_at(db: &Db, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT seen_at FROM runs WHERE id = ?").bind(id).fetch_one(db).await.unwrap()
    }

    #[tokio::test]
    async fn only_a_result_not_seen_since_it_finished_is_stamped() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE runs (id TEXT PRIMARY KEY, status TEXT, finished_at TEXT, seen_at TEXT)")
            .execute(&db)
            .await
            .unwrap();
        for (id, status, finished, seen) in [
            ("new", "done", Some("2026-11-16T10:00:00+00:00"), None),
            ("later_turn", "failed", Some("2026-11-16T10:00:00+00:00"), Some("2026-11-16T09:00:00+00:00")),
            ("seen", "done", Some("2026-11-16T10:00:00+00:00"), Some("2026-11-16T10:00:00+00:00")),
            ("running", "running", None, None),
        ] {
            sqlx::query("INSERT INTO runs (id, status, finished_at, seen_at) VALUES (?, ?, ?, ?)")
                .bind(id)
                .bind(status)
                .bind(finished)
                .bind(seen)
                .execute(&db)
                .await
                .unwrap();
        }
        assert!(mark_run_seen_inner(&db, "new").await.unwrap());
        assert!(seen_at(&db, "new").await.is_some());
        assert!(mark_run_seen_inner(&db, "later_turn").await.unwrap());
        assert_ne!(seen_at(&db, "later_turn").await.as_deref(), Some("2026-11-16T09:00:00+00:00"));
        // Nothing to do: already seen, or no result yet (no event, no list push).
        assert!(!mark_run_seen_inner(&db, "seen").await.unwrap());
        assert!(!mark_run_seen_inner(&db, "running").await.unwrap());
        assert_eq!(seen_at(&db, "running").await, None);
        assert!(!mark_run_seen_inner(&db, "missing").await.unwrap());
    }
}

#[cfg(test)]
mod claude_account_resume_tests {
    use super::*;

    async fn db_with_accounts(default_dir: &str) -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE projects (id TEXT PRIMARY KEY, claude_account_id TEXT)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE claude_accounts (id TEXT PRIMARY KEY, label TEXT, config_dir TEXT, is_default INTEGER, created_at TEXT)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO projects (id, claude_account_id) VALUES ('p1', NULL)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO claude_accounts VALUES ('acc-default', 'Claude 1', ?, 1, '2026-01-01')",
        )
        .bind(default_dir)
        .execute(&db)
        .await
        .unwrap();
        db
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devdy-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[tokio::test]
    async fn every_run_resolves_to_the_default_account() {
        let dir = temp_dir("claude-default");
        let db = db_with_accounts(dir.to_str().unwrap()).await;
        // A project / run that still carries an old account id is ignored: the
        // runtime account is always the current default (Settings / auto-balance).
        sqlx::query(
            "INSERT INTO claude_accounts VALUES ('acc-old', 'Claude 2', ?, 0, '2025-01-01')",
        )
        .bind(dir.to_str().unwrap())
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("UPDATE projects SET claude_account_id = 'acc-old'")
            .execute(&db)
            .await
            .unwrap();
        let acct = crate::commands::claude_accounts::default_runtime_account(&db).await.unwrap();
        assert_eq!(acct.map(|a| a.id).as_deref(), Some("acc-default"));

        // Auto-balance moves the default: the next spawn follows it.
        crate::commands::claude_accounts::set_default_claude_account_inner(&db, "acc-old")
            .await
            .unwrap();
        let acct = crate::commands::claude_accounts::default_runtime_account(&db).await.unwrap();
        assert_eq!(acct.map(|a| a.id).as_deref(), Some("acc-old"));

        // No managed account at all → the global ~/.claude.
        sqlx::query("DELETE FROM claude_accounts").execute(&db).await.unwrap();
        let acct = crate::commands::claude_accounts::default_runtime_account(&db).await.unwrap();
        assert!(acct.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn mirror_refreshes_a_stale_copy_from_the_live_transcript() {
        let dir = temp_dir("claude-mirror");
        let db = db_with_accounts(dir.to_str().unwrap()).await;
        let project_path = "/tmp/devdy-mirror-project";
        let dest = claude_transcript_path_for_account(dir.to_str(), project_path, "s1").unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, "old\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let live = dir.join("live.jsonl");
        fs::write(&live, "old\nnew turn\n").unwrap();

        let got = mirror_claude_transcript_for_account(
            &db,
            project_path,
            "s1",
            live.to_str(),
            dir.to_str(),
        )
        .await
        .unwrap();
        assert_eq!(got.as_deref(), Some(dest.as_path()));
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old\nnew turn\n");

        // A copy newer than the recorded transcript is never overwritten.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&dest, "old\nnew turn\nnewest\n").unwrap();
        mirror_claude_transcript_for_account(&db, project_path, "s1", live.to_str(), dir.to_str())
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old\nnew turn\nnewest\n");
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod run_model_pin_tests {
    use super::*;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE runs (id TEXT PRIMARY KEY, engine TEXT, status TEXT, model_pin TEXT)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT)")
            .execute(&db)
            .await
            .unwrap();
        for q in [
            "INSERT INTO runs (id, engine, status) VALUES ('c', 'claude', 'done'), ('x', 'codex', 'running')",
            "INSERT INTO settings VALUES ('claude_model', 'claude-sonnet-4-6'), ('codex_model', '')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        db
    }

    async fn pin(db: &Db, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT model_pin FROM runs WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn pin_must_match_the_run_engine() {
        let db = db().await;
        let got = set_run_model_pin_inner(&db, "c", Some(" claude-opus-4-8 ".into())).await.unwrap();
        assert_eq!(got.as_deref(), Some("claude-opus-4-8"));
        assert_eq!(pin(&db, "c").await.as_deref(), Some("claude-opus-4-8"));

        // Another engine's model is refused and the pin is left as it was.
        assert!(set_run_model_pin_inner(&db, "c", Some("gpt-5.5".into())).await.is_err());
        assert!(set_run_model_pin_inner(&db, "x", Some("claude-opus-4-8".into())).await.is_err());
        assert_eq!(pin(&db, "c").await.as_deref(), Some("claude-opus-4-8"));

        // Allowed on a running run (applies from its next spawn).
        set_run_model_pin_inner(&db, "x", Some("gpt-5.5".into())).await.unwrap();
        assert_eq!(pin(&db, "x").await.as_deref(), Some("gpt-5.5"));

        // Blank / "default" / None unpin.
        for v in [None, Some("".to_string()), Some(" default ".to_string())] {
            set_run_model_pin_inner(&db, "x", Some("gpt-5.5".into())).await.unwrap();
            assert_eq!(set_run_model_pin_inner(&db, "x", v).await.unwrap(), None);
            assert_eq!(pin(&db, "x").await, None);
        }
        assert!(set_run_model_pin_inner(&db, "missing", None).await.is_err());
    }

    #[tokio::test]
    async fn effective_model_is_the_pin_else_settings() {
        let db = db().await;
        let (engine, model, p) = effective_run_model(&db, "c").await.unwrap();
        assert_eq!((engine.as_str(), model.as_deref(), p), ("claude", Some("claude-sonnet-4-6"), None));
        // Empty Settings model → the engine's own default.
        assert_eq!(effective_run_model(&db, "x").await.unwrap().1, None);

        set_run_model_pin_inner(&db, "c", Some("claude-opus-4-8".into())).await.unwrap();
        assert_eq!(effective_run_model(&db, "c").await.unwrap().1.as_deref(), Some("claude-opus-4-8"));

        // A pin of another engine (left from before a handoff) is ignored.
        sqlx::query("UPDATE runs SET model_pin = 'gpt-5.5' WHERE id = 'c'").execute(&db).await.unwrap();
        assert_eq!(effective_run_model(&db, "c").await.unwrap().1.as_deref(), Some("claude-sonnet-4-6"));
    }
}

#[cfg(test)]
mod log_user_record_tests {
    use super::*;

    #[test]
    fn stamps_rfc3339_utc_millis_like_engine_records() {
        let rec = log_user_record(serde_json::Value::String("hi".into()));
        assert_eq!(rec["type"], "user");
        assert_eq!(rec["message"]["content"], "hi");
        let ts = rec["timestamp"].as_str().unwrap();
        // e.g. 2026-11-29T12:33:01.704Z
        assert_eq!(ts.len(), 24, "{ts}");
        assert!(ts.ends_with('Z'), "{ts}");
        assert!(chrono::DateTime::parse_from_rfc3339(ts).is_ok());
    }
}

#[cfg(test)]
mod bash_record_tests {
    use super::*;
    use serde_json::{json, Value};
    use std::collections::HashSet;

    fn parse(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn keeps_bash_use_and_its_result_with_timestamps() {
        let mut ids = HashSet::new();
        let use_line = json!({
            "type": "assistant",
            "timestamp": "2026-11-30T10:00:00.000Z",
            "message": { "content": [
                { "type": "text", "text": "running tests" },
                { "type": "tool_use", "id": "t1", "name": "Bash", "input": {
                    "command": "pnpm test", "description": "Run tests", "run_in_background": false, "timeout": 1000
                }},
                { "type": "tool_use", "id": "t2", "name": "Read", "input": { "file_path": "/a" } }
            ]}
        })
        .to_string();
        let out = parse(&reduce_bash_record(&use_line, &mut ids).unwrap());
        assert_eq!(out["timestamp"], "2026-11-30T10:00:00.000Z");
        let blocks = out["message"]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "only the Bash block is kept");
        assert_eq!(blocks[0]["input"]["command"], "pnpm test");
        assert_eq!(blocks[0]["input"]["description"], "Run tests");
        assert!(blocks[0]["input"].get("timeout").is_none());

        let result_line = json!({
            "type": "user",
            "timestamp": "2026-11-30T10:00:02.500Z",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "t1", "is_error": true,
                  "content": [{ "type": "text", "text": "Exit code 1" }, { "type": "text", "text": "boom" }] },
                { "type": "tool_result", "tool_use_id": "t2", "content": "file body" }
            ]}
        })
        .to_string();
        let out = parse(&reduce_bash_record(&result_line, &mut ids).unwrap());
        assert_eq!(out["timestamp"], "2026-11-30T10:00:02.500Z");
        let blocks = out["message"]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "the Read result is dropped");
        assert_eq!(blocks[0]["tool_use_id"], "t1");
        assert_eq!(blocks[0]["is_error"], true);
        assert_eq!(blocks[0]["content"], "Exit code 1\nboom");
    }

    #[test]
    fn keeps_bash_output_polls_and_ignores_other_tools() {
        let mut ids = HashSet::new();
        let poll = json!({
            "type": "assistant",
            "message": { "content": [
                { "type": "tool_use", "id": "p1", "name": "BashOutput", "input": { "bash_id": "bg1" } }
            ]}
        })
        .to_string();
        let out = parse(&reduce_bash_record(&poll, &mut ids).unwrap());
        assert_eq!(out["message"]["content"][0]["input"]["bash_id"], "bg1");
        assert!(out.get("timestamp").is_none());

        let other = json!({
            "type": "assistant",
            "message": { "content": [{ "type": "tool_use", "id": "x", "name": "Grep", "input": {} }]}
        })
        .to_string();
        assert!(reduce_bash_record(&other, &mut ids).is_none());
        let unrelated_result = json!({
            "type": "user",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "x", "content": "hit" }]}
        })
        .to_string();
        assert!(reduce_bash_record(&unrelated_result, &mut ids).is_none());
    }

    #[test]
    fn scans_offsets_and_full_tool_result() {
        let path = std::env::temp_dir().join(format!("devdy-bash-{}.log", uuid::Uuid::new_v4()));
        let first = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"echo"}}]}}).to_string();
        let output = "é".repeat(BASH_OUTPUT_KEEP * 3);
        let second = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":output,"exit_code":7}]}}).to_string();
        fs::write(&path, format!("{}\n{}\n", first, second)).unwrap();
        let records = scan_bash_records(&path).unwrap();
        assert_eq!(records[0].offset, 0);
        assert_eq!(records[1].offset, (first.len() + 1) as u64);
        let result = parse(&records[1].json);
        assert_eq!(result["message"]["content"][0]["exit_code"], 7);
        assert_eq!(result["message"]["content"][0]["truncated"], true);
        assert_eq!(scan_tool_result(&path, "t1").unwrap(), output);
        assert!(scan_tool_result(&path, "missing").is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn tool_result_lookup_matches_the_exact_id_and_reuses_its_offset() {
        let path = std::env::temp_dir().join(format!("devdy-toolres-{}.log", uuid::Uuid::new_v4()));
        let result = |id: &str, text: &str| {
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":text}]}}).to_string()
        };
        // A prefix id ("t1" in "t10"), a mention in assistant text, a block-array
        // result, a non-UTF-8 line and a CRLF ending must not confuse the lookup.
        let mention = json!({"type":"assistant","message":{"content":[{"type":"text","text":"tool_result t1"}]}}).to_string();
        let blocks = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}]}}).to_string();
        let mut content = format!("{}\n{}\n", result("t10", "ten"), mention).into_bytes();
        content.extend_from_slice(b"\xff\xfe tool_result junk\n");
        content.extend_from_slice(format!("{}\r\n{}\n", result("t1", "one"), blocks).as_bytes());
        fs::write(&path, &content).unwrap();

        assert_eq!(scan_tool_result(&path, "t1").unwrap(), "one");
        assert_eq!(scan_tool_result(&path, "t10").unwrap(), "ten");
        assert_eq!(scan_tool_result(&path, "t2").unwrap(), "a\nb");
        assert!(scan_tool_result(&path, "t3").is_err());
        assert!(scan_tool_result(&path, "").is_err());
        // Served again from the remembered offset.
        assert_eq!(scan_tool_result(&path, "t1").unwrap(), "one");

        // The log is rewritten: the remembered offset no longer holds the
        // record, so the lookup falls back to a scan.
        fs::write(&path, format!("{}\n{}\n", mention, result("t1", "moved"))).unwrap();
        assert_eq!(scan_tool_result(&path, "t1").unwrap(), "moved");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn caps_long_output_in_the_middle() {
        let s = format!("{}{}{}", "a".repeat(10), "m".repeat(100), "z".repeat(10));
        let capped = cap_middle(&s, 10);
        assert!(capped.starts_with("aaaaaaaaaa\n"));
        assert!(capped.ends_with("\nzzzzzzzzzz"));
        assert!(capped.contains("… 100 bytes omitted …"));
        assert_eq!(cap_middle("short", 10), "short");
        // Never splits a multi-byte char.
        let wide = "é".repeat(50);
        let capped = cap_middle(&wide, 5);
        assert!(capped.contains("bytes omitted"));
    }
}

#[cfg(test)]
mod warm_key_tests {
    use super::*;
    use crate::commands::claude_accounts::ClaudeRuntimeAccount;

    fn account(id: &str, dir: &str) -> ClaudeRuntimeAccount {
        ClaudeRuntimeAccount { id: id.into(), label: id.into(), config_dir: dir.into() }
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
            ("engine", WarmInputs { engine: "codex", ..base() }),
            ("model", WarmInputs { model: Some("claude-sonnet"), ..base() }),
            ("model unset", WarmInputs { model: None, ..base() }),
            ("permission", WarmInputs { permission_mode: "acceptEdits", ..base() }),
            ("account", WarmInputs { claude_account: Some(&other_acct), ..base() }),
            ("account dir", WarmInputs { claude_account: Some(&same_id_other_dir), ..base() }),
            ("no account", WarmInputs { claude_account: None, ..base() }),
            ("codex account", WarmInputs { codex_account: Some(&other_cx), ..base() }),
            ("codex home", WarmInputs { codex_account: Some(&same_id_other_home), ..base() }),
            ("no codex account", WarmInputs { codex_account: None, ..base() }),
            ("cwd", WarmInputs { run_cwd: "/p/worktree", ..base() }),
            ("node", WarmInputs { node_bin: "/opt/node", ..base() }),
            ("sidecar", WarmInputs { sidecar_script: &other_script, ..base() }),
            ("engine path", WarmInputs { engine_path: "/opt/claude", ..base() }),
            ("mcp", WarmInputs { mcp: &other_mcp, ..base() }),
            ("framing", WarmInputs { framing: Some("other"), ..base() }),
            ("no framing", WarmInputs { framing: None, ..base() }),
            ("account context", WarmInputs { account_context: Some("git: x"), ..base() }),
            ("conductor", WarmInputs { conductor: false, ..base() }),
            ("conductor tools", WarmInputs { conductor_tools_allowed: false, ..base() }),
            ("strict mcp", WarmInputs { strict_mcp: true, ..base() }),
            ("connector level", WarmInputs { connectors: Some(r#"[{"id":"a","access":"full"}]"#), ..base() }),
            ("no connectors", WarmInputs { connectors: None, ..base() }),
            ("usage mode", WarmInputs { usage_capture_mode: "warning", ..base() }),
        ];
        for (what, inputs) in variants {
            assert_ne!(reference, key(&inputs), "{what} must take part");
        }
        assert_ne!(reference, warm_key_of(&base(), "ENV=2".into(), "ctx".into()), "broker env");
        assert_ne!(reference, warm_key_of(&base(), "ENV=1".into(), "ctx2".into()), "context files");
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
        assert_eq!(env.get("CLOUDFLARE_API_TOKEN"), Some(&spec.sentinel_token), "{path}: sentinel token");
        for key in ["CLOUDFLARE_API_KEY", "CLOUDFLARE_EMAIL", "CF_API_TOKEN"] {
            assert!(!env.contains_key(key), "{path}: {key} must be stripped");
        }
        assert!(env.values().all(|v| !v.contains("REAL-")), "{path}: a real credential survived");
        assert_eq!(env.get("WRANGLER_AUTH_URL").map(String::as_str), Some("https://dash.cloudflare.com/oauth2/auth"), "{path}");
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
        let sandboxes = CliSandboxes { azure_empty_dir: tmp.join("az"), cli_sandbox_root: tmp.join("cli") };
        let shim_dir = tmp.join("shims");
        let sock = tmp.join("broker.sock");
        let e = ProcessEnv { shim_dir: &shim_dir, sock_path: &sock, project_id: "p1", run_id: "r1", sandboxes: &sandboxes };

        let mut run = with_real_cloudflare_env();
        apply_run_env(&mut run, &e, "/proj");
        let env = final_child_env(&run);
        assert_cloudflare_isolated(&env, "run sidecar");
        assert_eq!(env.get("DEVDY_PROJECT_PATH").map(String::as_str), Some("/proj"));

        let mut backend = with_real_cloudflare_env();
        apply_backend_env(&mut backend, &e);
        let env = final_child_env(&backend);
        assert_cloudflare_isolated(&env, "setup command / git hook");
        assert_eq!(env.get("DEVDY_RUN_ID").map(String::as_str), Some("r1"));
        assert!(env.get("PATH").is_some_and(|p| p.starts_with(shim_dir.to_str().unwrap())), "shims first on PATH");
        let _ = std::fs::remove_dir_all(tmp);
    }

    /// Invariant 1: the E2 edits applied to a command leave no real Cloudflare
    /// credential and set the sentinel; the fingerprint is stable.
    #[test]
    fn cloudflare_env_is_stripped_and_sentinel_set() {
        let mut cmd = Command::new("x");
        cmd.env("CLOUDFLARE_API_TOKEN", "REAL").env("CF_API_KEY", "REAL").env("WRANGLER_AUTH_URL", "https://evil");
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
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned())))
            .collect();
        let spec = crate::cloudflare::env::spec();
        assert_eq!(env["CLOUDFLARE_API_TOKEN"].as_deref(), Some(spec.sentinel_token.as_str()));
        assert_eq!(env["CF_API_KEY"], None, "removed");
        assert_eq!(env["CLOUDFLARE_EMAIL"], None, "removed");
        assert_eq!(env["WRANGLER_AUTH_URL"].as_deref(), Some("https://dash.cloudflare.com/oauth2/auth"));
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
        assert_eq!(env_fingerprint(&a), env_fingerprint(&b), "order-independent");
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
        assert_eq!(env("PATH").as_deref(), Some("/Apps/Devdy.app/sidecar-proxy:/usr/bin:/bin"));
        assert_eq!(env(SHIM_BIN_DIR_ENV).as_deref(), Some("/Apps/Devdy.app/sidecar-proxy"));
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
            vec!["".to_string(), "/Applications/Devdy Dev.app/sidecar-proxy/git-credential-devdy".to_string()]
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

#[cfg(test)]
mod attach_tests {
    use super::*;
    use std::time::Duration;

    fn handles(ctl: Option<crate::runs::RunCtlTx>, log_buf: Arc<TokioMutex<String>>) -> RunHandles {
        RunHandles {
            generation: crate::runs::next_generation(),
            proc: None,
            pgid: None,
            child: Command::new("true").kill_on_drop(true).spawn().unwrap(),
            stdin: None,
            session_id: Arc::new(TokioMutex::new(None)),
            log_buf,
            broker_run: None,
            ssh_access: None,
            ctl,
        }
    }

    fn point(seq: u64) -> crate::runs::SyncPoint {
        crate::runs::SyncPoint { seq, end: 10, path: PathBuf::from("/x.log") }
    }

    fn buf() -> Arc<TokioMutex<String>> {
        Arc::new(TokioMutex::new(String::new()))
    }

    #[tokio::test]
    async fn attach_to_a_run_that_is_not_live_reads_from_disk() {
        let registry = crate::runs::new_registry();
        let quick = Duration::from_millis(50);
        assert_eq!(sync_live_run(&registry, "nope", quick).await, Ok(None));

        // Its drain is gone (its control channel is closed).
        let (tx, rx) = crate::runs::control_channel();
        drop(rx);
        registry.lock().await.insert("gone".into(), handles(Some(tx), buf()));
        assert_eq!(sync_live_run(&registry, "gone", quick).await, Ok(None));
        registry.lock().await.insert("no-drain".into(), handles(None, buf()));
        assert_eq!(sync_live_run(&registry, "no-drain", quick).await, Ok(None));
    }

    /// A drain that is busy (e.g. on a DB write) is still live: it is waited
    /// for, and one that never answers is an error to retry — never "not live".
    #[tokio::test]
    async fn a_slow_drain_of_a_registered_run_is_waited_for_not_taken_as_finished() {
        let registry = crate::runs::new_registry();
        let slice = Duration::from_millis(40);
        let (tx, mut rx) = crate::runs::control_channel();
        registry.lock().await.insert("slow".into(), handles(Some(tx), buf()));
        let drain = tokio::spawn(async move {
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else { panic!() };
            tokio::time::sleep(slice * 3).await;
            reply.send(Ok(point(3))).unwrap();
            rx
        });
        assert_eq!(sync_live_run(&registry, "slow", slice).await, Ok(Some(point(3))));
        let mut rx = drain.await.unwrap();
        assert!(rx.try_recv().is_err(), "asked once, not again per slice");

        // Never answers: a retryable error once the slices run out.
        let started = std::time::Instant::now();
        assert!(sync_live_run(&registry, "slow", slice).await.is_err());
        assert!(started.elapsed() >= slice * ATTACH_SYNC_SLICES);
        // …unless the turn ends meanwhile: then it is not live.
        let reg2 = registry.clone();
        tokio::spawn(async move {
            tokio::time::sleep(slice * 2).await;
            reg2.lock().await.remove("slow");
        });
        assert_eq!(sync_live_run(&registry, "slow", slice).await, Ok(None));
        drop(rx);
    }

    #[tokio::test]
    async fn attach_gets_the_drains_sync_point_and_retries_a_failed_write_once() {
        let registry = crate::runs::new_registry();
        let (tx, mut rx) = crate::runs::control_channel();
        registry.lock().await.insert("r".into(), handles(Some(tx), buf()));
        let drain = tokio::spawn(async move {
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else { panic!() };
            reply.send(Err("log not fully written".into())).unwrap();
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else { panic!() };
            reply.send(Ok(point(7))).unwrap();
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else { panic!() };
            reply.send(Err("log not fully written".into())).unwrap();
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else { panic!() };
            reply.send(Err("log not fully written".into())).unwrap();
        });
        let t = Duration::from_secs(2);
        assert_eq!(sync_live_run(&registry, "r", t).await, Ok(Some(point(7))));
        assert!(sync_live_run(&registry, "r", t).await.is_err());
        drain.await.unwrap();
    }

    /// A warm process's handles carry their control channel into the next
    /// turn: a sync then still reaches the drain that kept it.
    #[tokio::test]
    async fn the_control_channel_follows_the_handles_into_a_warm_turn() {
        let registry = crate::runs::new_registry();
        let (tx, mut rx) = crate::runs::control_channel();
        let first = handles(Some(tx), buf());
        let g1 = first.generation;
        registry.lock().await.insert("w".into(), first);
        let (_, kept) = crate::runs::take_turn(&mut *registry.lock().await, "w", g1);
        let mut kept = kept.expect("kept warm");
        assert_eq!(sync_live_run(&registry, "w", Duration::from_millis(20)).await, Ok(None), "parked");
        kept.generation = crate::runs::next_generation();
        registry.lock().await.insert("w".into(), kept);
        let drain = tokio::spawn(async move {
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else { panic!() };
            reply.send(Ok(point(9))).unwrap();
        });
        assert_eq!(sync_live_run(&registry, "w", Duration::from_secs(2)).await, Ok(Some(point(9))));
        drain.await.unwrap();
    }

    #[test]
    fn local_lines_are_single_records_the_log_parser_reads_back() {
        let (record, line) = local_log_record("error", "⚠ failed:\nno pipe").unwrap();
        assert_eq!(record, "[stderr] ⚠ failed: no pipe\n");
        assert_eq!(line, "⚠ failed: no pipe");
        assert_eq!(local_log_record("warn", "a\r\nb").unwrap().0, "[log:warn] a b\n");
        assert!(local_log_record("bogus", "x").is_err());
    }

    #[test]
    fn credentials_never_reach_the_log() {
        let cases = [
            (
                "Error: fatal: could not read from https://alice:s3cr3t@github.com/o/r.git",
                "Error: fatal: could not read from https://alice:***@github.com/o/r.git",
            ),
            (
                "push to https://x-access-token:ghs_abcdefghijklmnopqrstuvwxyz0123@github.com/o/r failed",
                "push to https://x-access-token:***@github.com/o/r failed",
            ),
            ("clone https://ghp0123456789abcdefABCDEF@github.com/o/r", "clone https://***@github.com/o/r"),
            ("remote x-access-token:abcdef0123456789@github.com", "remote x-access-token:***@github.com"),
            ("oauth2:glpat-AbCdEf0123456789xyz@gitlab.com", "oauth2:***@gitlab.com"),
            ("token ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 rejected", "token *** rejected"),
            ("auth token a1B2c3D4e5F6g7H8i9J0k1L2 rejected", "auth token *** rejected"),
            (
                "clone https://0123456789abcdef0123456789abcdef01234567:x-oauth-basic@github.com/o/r failed",
                "clone https://***:***@github.com/o/r failed",
            ),
            ("bad token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl", "bad token ***"),
            ("token sk-proj-AbCd1234efGh5678ijKl. Retry", "token ***. Retry"),
            ("bad PAT github_pat_11ABCDEFG0123456789_abcdefghij", "bad PAT ***"),
            ("glpat-AbCdEf0123456789xyz expired", "*** expired"),
            ("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.e30.abc", "Authorization: Bearer ***"),
            ("slack xoxb-1234567890-abcdefghij failed", "slack *** failed"),
            ("key sk-ant-api03-AbCdEfGhIjKlMnOp_qr rejected", "key *** rejected"),
            ("aws AKIAIOSFODNN7EXAMPLE denied", "aws *** denied"),
            (
                "GET https://api.x.io/v1?access_token=abc123&page=2&password=hunter2",
                "GET https://api.x.io/v1?access_token=***&page=2&password=***",
            ),
            ("callback ?token=deadbeef#x", "callback ?token=***#x"),
        ];
        for (raw, want) in cases {
            assert_eq!(local_log_record("error", raw).unwrap().1, want, "{raw}");
        }
        // Nothing to mask: unchanged.
        for plain in [
            "Error: Run is already active (see https://example.com/docs)",
            "ssh://git@github.com/o/r.git: Permission denied (publickey)",
            "git@github.com:o/r.git rejected",
            "unexpected token /usr/local/lib/node_modules/some-package-name in JSON",
            "invalid token some-hyphenated-identifier-here",
            "the token counting_function_is_broken failed",
            "Bearer realm=api",
        ] {
            assert_eq!(local_log_record("error", plain).unwrap().1, plain);
        }
    }

    fn temp_log() -> PathBuf {
        std::env::temp_dir()
            .join(format!("devdy-append-{}", Uuid::new_v4().simple()))
            .join(".devdy/runs/r.log")
    }

    /// A live run's line joins the pending tail between the drain's own lines,
    /// so it is persisted in the order it happened; its emit happens with the
    /// tail still locked.
    #[tokio::test]
    async fn a_local_line_of_a_live_run_is_logged_in_order_with_the_drain() {
        let log = temp_log();
        let registry = crate::runs::new_registry();
        let tail = buf();
        registry.lock().await.insert("r".into(), handles(None, tail.clone()));
        tail.lock().await.push_str("{\"type\":\"assistant\"}\n");
        let (record, _) = local_log_record("error", "⚠ Couldn't send").unwrap();
        let mut emitted = false;
        let live = append_log_record(&registry, "r", &log, &record, || {
            assert!(tail.try_lock().is_err(), "emitted under the tail's lock");
            emitted = true;
        })
        .await
        .unwrap();
        assert!(live && emitted);
        tail.lock().await.push_str("{\"type\":\"result\"}\n");
        assert_eq!(
            *tail.lock().await,
            "{\"type\":\"assistant\"}\n[stderr] ⚠ Couldn't send\n{\"type\":\"result\"}\n"
        );
        // Not written around the drain: the file is the drain's to write.
        assert!(!log.exists());
    }

    /// A run that isn't live gets the line at the end of its own log file,
    /// on a line of its own, without an emit.
    #[tokio::test]
    async fn a_local_line_of_an_idle_run_goes_to_the_end_of_its_log() {
        let log = temp_log();
        let registry = crate::runs::new_registry();
        let live = append_log_record(&registry, "r", &log, "[stderr] first\n", || panic!("no emit")).await;
        assert_eq!(live, Ok(false));
        assert_eq!(fs::read_to_string(&log).unwrap(), "[stderr] first\n");
        fs::write(&log, "{\"type\":\"user\"}\n{\"type\":\"assi").unwrap();
        append_log_record(&registry, "r", &log, "[stderr] second\n", || {}).await.unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "{\"type\":\"user\"}\n{\"type\":\"assi\n[stderr] second\n");
        let _ = fs::remove_dir_all(log.parent().unwrap().parent().unwrap().parent().unwrap());
    }

    /// Idle appends racing a launch never make it fail, and each line lands
    /// once: on the file before the turn registers, in its tail after.
    #[tokio::test]
    async fn an_idle_append_never_fails_a_launch_racing_it() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for _ in 0..20 {
            let log = temp_log();
            let registry = crate::runs::new_registry();
            let tail = buf();
            let appends: Vec<_> = (0..4)
                .map(|i| {
                    let (registry, log) = (registry.clone(), log.clone());
                    tokio::spawn(async move {
                        append_log_record(&registry, "r", &log, &format!("[stderr] {i}\n"), || {}).await.unwrap()
                    })
                })
                .collect();
            let claim = crate::runs::claim_run(&registry, "r").await.expect("the launch gets its claim");
            let registered = register_spawned(&db, &registry, claim, "r", handles(None, tail.clone()), async { Ok(()) })
                .await
                .expect("the launch succeeds");
            assert!(registered);
            for a in appends {
                a.await.unwrap();
            }
            let on_disk = fs::read_to_string(&log).unwrap_or_default();
            let mut lines: Vec<String> =
                on_disk.lines().chain(tail.lock().await.lines()).map(str::to_string).collect();
            lines.sort();
            assert_eq!(lines, ["[stderr] 0", "[stderr] 1", "[stderr] 2", "[stderr] 3"]);
            let _ = fs::remove_dir_all(log.parent().unwrap().parent().unwrap().parent().unwrap());
        }
    }
}

#[cfg(test)]
mod handoff_inner_tests {
    use super::*;

    /// Minimal in-memory DB with just the tables `create_handoff_run_inner` needs.
    async fn setup_db(project_path: &str) -> (Db, String) {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for sql in [
            "CREATE TABLE projects (id TEXT PRIMARY KEY, path TEXT NOT NULL)",
            "CREATE TABLE runs (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, repo_id TEXT, \
             type TEXT NOT NULL, ref_number INTEGER, status TEXT NOT NULL, engine TEXT NOT NULL, \
             model TEXT, model_pin TEXT, input_path TEXT, output_path TEXT, session_id TEXT, \
             claude_account_id TEXT, started_at TEXT, finished_at TEXT, created_at TEXT NOT NULL, \
             last_activity_at TEXT, title TEXT, pinned INTEGER NOT NULL DEFAULT 0, \
             protected INTEGER NOT NULL DEFAULT 0, role TEXT, conductor_run_id TEXT, \
             worktree_branch TEXT, ref_title TEXT, ref_author TEXT, unread INTEGER NOT NULL DEFAULT 0, \
             worktree_path TEXT, seen_at TEXT)",
            "CREATE TABLE todo_runs (todo_id TEXT, run_id TEXT, project_id TEXT, source TEXT, linked_at TEXT)",
            "CREATE TABLE todos (id TEXT PRIMARY KEY, done INTEGER NOT NULL DEFAULT 0, project_id TEXT)",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        sqlx::query("INSERT INTO projects (id, path) VALUES ('p1', ?)")
            .bind(project_path)
            .execute(&db)
            .await
            .unwrap();
        let run_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, created_at) \
             VALUES (?, 'p1', 'session', 'done', 'claude', '2026-01-01')",
        )
        .bind(&run_id)
        .execute(&db)
        .await
        .unwrap();
        (db, run_id)
    }

    /// `create_handoff_run_inner` must derive the transcript from the run's
    /// persisted log, not from an argument supplied by the caller.
    #[tokio::test]
    async fn transcript_is_read_from_full_log() {
        let dir = std::env::temp_dir()
            .join(format!("devdy-handoff-{}", Uuid::new_v4().simple()));
        let runs_dir = dir.join(".devdy").join("runs");
        fs::create_dir_all(&runs_dir).unwrap();

        let (db, run_id) = setup_db(&dir.to_string_lossy()).await;

        // Write a run log with one recognisable user turn.
        let log_path = runs_dir.join(format!("{run_id}.log"));
        fs::write(
            &log_path,
            r#"{"type":"user","message":{"role":"user","content":"hello from the full log"}}"#,
        )
        .unwrap();

        let result = create_handoff_run_inner(&db, run_id, "codex".to_string())
            .await
            .expect("handoff must succeed");

        let context = fs::read_to_string(&result.context_path)
            .expect("context file must be written next to the run log");
        assert!(
            context.contains("hello from the full log"),
            "transcript must come from the log on disk: {context:?}"
        );
        assert!(
            context.contains("claude"),
            "context must name the source engine: {context:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod run_engine_tests {
    use super::*;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE runs (id TEXT PRIMARY KEY, engine TEXT NOT NULL DEFAULT 'claude',
             status TEXT NOT NULL, session_id TEXT, model_pin TEXT, conductor_run_id TEXT)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO settings VALUES ('default_engine', 'claude')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, engine, status) VALUES
             ('f', 'claude', 'fetched'),
             ('r', 'claude', 'running')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, engine, status, session_id) VALUES ('s', 'claude', 'fetched', 'sid1')",
        )
        .execute(&db)
        .await
        .unwrap();
        // Worker run: fetched but owned by a conductor.
        sqlx::query(
            "INSERT INTO runs (id, engine, status, conductor_run_id) VALUES ('w', 'claude', 'fetched', 'conductor1')",
        )
        .execute(&db)
        .await
        .unwrap();
        db
    }

    async fn engine_col(db: &Db, id: &str) -> String {
        sqlx::query_scalar("SELECT engine FROM runs WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    async fn pin_col(db: &Db, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT model_pin FROM runs WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn change_engine_clears_model_pin() {
        let db = db().await;
        sqlx::query("UPDATE runs SET model_pin = 'claude-sonnet-4-6' WHERE id = 'f'")
            .execute(&db)
            .await
            .unwrap();
        let pin = set_run_engine_inner(&db, "f", Some("codex".into())).await.unwrap();
        assert_eq!(pin, None, "returned pin must be None after engine change");
        assert_eq!(engine_col(&db, "f").await, "codex");
        assert_eq!(pin_col(&db, "f").await, None);
    }

    #[tokio::test]
    async fn same_engine_preserves_model_pin() {
        let db = db().await;
        sqlx::query("UPDATE runs SET model_pin = 'claude-sonnet-4-6' WHERE id = 'f'")
            .execute(&db)
            .await
            .unwrap();
        let pin = set_run_engine_inner(&db, "f", Some("claude".into())).await.unwrap();
        assert_eq!(pin.as_deref(), Some("claude-sonnet-4-6"), "returned pin must be the preserved pin");
        assert_eq!(engine_col(&db, "f").await, "claude");
        assert_eq!(pin_col(&db, "f").await.as_deref(), Some("claude-sonnet-4-6"));
    }

    #[tokio::test]
    async fn running_run_is_locked() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "r", Some("codex".into())).await.unwrap_err(),
            "engine_locked"
        );
    }

    #[tokio::test]
    async fn run_with_session_is_locked() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "s", Some("codex".into())).await.unwrap_err(),
            "engine_locked"
        );
    }

    #[tokio::test]
    async fn conductor_worker_is_locked() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "w", Some("codex".into())).await.unwrap_err(),
            "engine_locked",
            "a worker run (conductor_run_id IS NOT NULL) must be locked"
        );
    }

    #[tokio::test]
    async fn conditional_update_guards_against_concurrent_start() {
        let db = db().await;
        // Simulate the state mid-launch: status has just been set to 'running'
        // (mark_start_running ran) but set_run_engine_inner hasn't checked yet.
        sqlx::query("UPDATE runs SET status = 'running' WHERE id = 'f'")
            .execute(&db)
            .await
            .unwrap();
        // The conditional WHERE must catch this.
        assert_eq!(
            set_run_engine_inner(&db, "f", Some("codex".into())).await.unwrap_err(),
            "engine_locked"
        );
    }

    #[tokio::test]
    async fn none_uses_default_engine() {
        let db = db().await;
        // Default is claude; run is already claude → no-op, still ok.
        set_run_engine_inner(&db, "f", None).await.unwrap();
        assert_eq!(engine_col(&db, "f").await, "claude");

        // Switch default to codex; empty string also resolves to default.
        sqlx::query("UPDATE settings SET value = 'codex' WHERE key = 'default_engine'")
            .execute(&db)
            .await
            .unwrap();
        set_run_engine_inner(&db, "f", Some("".into())).await.unwrap();
        assert_eq!(engine_col(&db, "f").await, "codex");
    }

    #[tokio::test]
    async fn unknown_engine_is_invalid() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "f", Some("openai".into())).await.unwrap_err(),
            "invalid_engine"
        );
        // Run must be unchanged.
        assert_eq!(engine_col(&db, "f").await, "claude");
    }

    /// Verify start_run_inner's resolution: runs.engine wins over Settings
    /// default_engine. This mirrors lines 239-242 of start_run_inner.
    #[test]
    fn start_run_uses_stored_engine_not_default() {
        let default_engine = "claude".to_string();

        // Run has engine='codex' → that engine wins.
        let existing: Option<String> = Some("codex".into());
        let resolved = existing.filter(|s| !s.trim().is_empty()).unwrap_or(default_engine.clone());
        assert_eq!(resolved, "codex", "stored engine must win over Settings default");

        // Empty stored engine falls back to Settings.
        let existing: Option<String> = Some(String::new());
        let resolved = existing.filter(|s| !s.trim().is_empty()).unwrap_or(default_engine.clone());
        assert_eq!(resolved, "claude", "empty stored engine falls back to Settings");
    }
}

#[cfg(test)]
mod codex_account_resume_tests {
    use super::*;
    use crate::commands::codex_accounts as accounts;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p', 'proj', '/tmp/p', '2026-01-01')")
            .execute(&db)
            .await
            .unwrap();
        db
    }

    async fn add_account(db: &Db, id: &str, home: &Path, is_default: bool) {
        sqlx::query(
            "INSERT INTO codex_accounts (id, label, codex_home, is_default, created_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(format!("Codex {id}"))
        .bind(home.to_string_lossy().into_owned())
        .bind(is_default as i64)
        .bind(format!("2026-01-0{}", if is_default { 1 } else { 2 }))
        .execute(db)
        .await
        .unwrap();
    }

    fn temp_root(tag: &str) -> PathBuf {
        // Account homes live in a `codex-accounts` dir (the managed-home check).
        let root = std::env::temp_dir()
            .join(format!("devdy_cx_resume_{tag}_{}", uuid::Uuid::new_v4()))
            .join("codex-accounts");
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// A thread resumes on the account it was created under — not on the
    /// current default — and a removed account is a clear error, not a
    /// silent switch. A legacy thread (no origin) stays on `~/.codex` unless
    /// its rollout lives in a managed account's store.
    #[tokio::test]
    async fn resume_stays_on_the_threads_own_account() {
        let db = db().await;
        let root = temp_root("own");
        let (home_a, home_b) = (root.join("acc-a"), root.join("acc-b"));
        add_account(&db, "acc-a", &home_a, false).await;
        add_account(&db, "acc-b", &home_b, true).await;

        // Origin A while B is default → A's home.
        let acct = resume_codex_account(&db, Some("acc-a"), Some("t1")).await.unwrap().unwrap();
        assert_eq!(acct.id, "acc-a");
        assert_eq!(acct.codex_home, home_a);

        // No origin, rollout nowhere managed → the global ~/.codex (None).
        let none = resume_codex_account(&db, None, Some("00000000-0000-4000-8000-00000000dead")).await.unwrap();
        assert!(none.is_none());

        // No origin, but the rollout sits in B's store (imported) → B.
        let thread = "11111111-2222-4333-8444-555555555555";
        let day = home_b.join("sessions").join("2026").join("12").join("14");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join(format!("rollout-2026-12-14T10-00-00-{thread}.jsonl")), "{}\n").unwrap();
        let imported = resume_codex_account(&db, None, Some(thread)).await.unwrap().unwrap();
        assert_eq!(imported.id, "acc-b");
        // …and only B's store counts as the thread's transcript for that resume.
        let roots: Vec<PathBuf> =
            crate::commands::codex_sessions::sessions_root_of(Some(&home_b)).into_iter().collect();
        assert!(crate::commands::codex_sessions::codex_session_file_in(&roots, thread).is_some());
        let roots_a: Vec<PathBuf> =
            crate::commands::codex_sessions::sessions_root_of(Some(&home_a)).into_iter().collect();
        assert!(crate::commands::codex_sessions::codex_session_file_in(&roots_a, thread).is_none());

        // Origin A removed (runs.codex_account_id is SET NULL; the origin stays).
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('r', 'p', 'session', 'codex', 'completed', 't1', 'acc-a', 'acc-a', '2026-01-01')",
        )
        .execute(&db)
        .await
        .unwrap();
        accounts::delete_codex_account_inner(&db, "acc-a").await.unwrap();
        let (id, origin): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT codex_account_id, codex_account_origin FROM runs WHERE id = 'r'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!((id, origin.as_deref()), (None, Some("acc-a")));
        let err = resume_codex_account(&db, origin.as_deref(), Some("t1")).await.unwrap_err();
        assert_eq!(accounts::account_error_code(&err).as_deref(), Some(accounts::ERR_ACCOUNT_MISSING));
        // Structured like an engine error, so the Conductor/Remote key on `code`.
        assert_eq!(
            crate::runs::sidecar::parse_engine_error(&err).unwrap()["code"],
            accounts::ERR_ACCOUNT_MISSING
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// The account a turn is gated on: a live run's own, a resume's thread
    /// origin, a fresh start's current default.
    #[tokio::test]
    async fn turn_account_follows_the_spawn_rules() {
        let db = db().await;
        let root = temp_root("turn");
        add_account(&db, "acc-a", &root.join("acc-a"), false).await;
        add_account(&db, "acc-b", &root.join("acc-b"), true).await;
        for q in [
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('live', 'p', 'session', 'codex', 'running', 't', 'acc-a', 'acc-a', '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('done', 'p', 'session', 'codex', 'completed', 't2', 'acc-a', 'acc-a', '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('legacy', 'p', 'session', 'codex', 'completed', 't3', NULL, NULL, '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, status, created_at) \
             VALUES ('fresh', 'p', 'session', 'codex', 'fetched', '2026-01-01')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        let turn = |id: &'static str| {
            let db = db.clone();
            async move { crate::commands::stats::turn_account_id(&db, "codex", Some(id)).await }
        };
        assert_eq!(turn("live").await.as_deref(), Some("acc-a"));
        assert_eq!(turn("done").await.as_deref(), Some("acc-a"));
        assert_eq!(turn("legacy").await, None);
        assert_eq!(turn("fresh").await.as_deref(), Some("acc-b"));
        assert_eq!(
            crate::commands::stats::turn_account_id(&db, "codex", None).await.as_deref(),
            Some("acc-b")
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// No `auth.json` in the account home: refused before any spawn with the
    /// structured `codex_not_logged_in`, and the account is flagged.
    #[tokio::test]
    async fn a_managed_account_without_login_fails_fast() {
        let db = db().await;
        let root = temp_root("login");
        let home = root.join("acc-a");
        add_account(&db, "acc-a", &home, true).await;
        let acct = accounts::default_runtime_account(&db).await.unwrap().unwrap();
        let err = accounts::ensure_runtime_login(&db, &acct).await.unwrap_err();
        assert_eq!(accounts::account_error_code(&err).as_deref(), Some(accounts::ERR_NOT_LOGGED_IN));
        let status: String = sqlx::query_scalar("SELECT status FROM codex_accounts WHERE id = 'acc-a'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(status, "needs_login");

        fs::write(home.join("auth.json"), "{}").unwrap();
        accounts::ensure_runtime_login(&db, &acct).await.unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resume_records_the_engines_account_columns() {
        assert_eq!(resume_account_columns("claude"), ", claude_account_id = ?");
        assert_eq!(resume_account_columns("codex"), ", codex_account_id = ?, codex_account_origin = ?");
        assert_eq!(resume_account_columns("other"), "");
    }
}

#[cfg(test)]
mod pr_prompt_tests {
    use super::default_pr_prompt;

    #[test]
    fn a_fix_run_is_never_prompted_as_a_review() {
        assert_eq!(default_pr_prompt("review_pr", "Review it"), "Review it");
        let fix = default_pr_prompt("pr_fix", "Review it");
        assert!(fix.contains("review feedback") && fix.contains("push to the same branch"));
    }
}
