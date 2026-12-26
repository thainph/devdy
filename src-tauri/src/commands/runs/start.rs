//! Starting a run: payloads, `start_run` / `start_run_inner`, and the spawn/register helpers.

use super::*;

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
pub(super) fn images_payload(images: &[ImageAttachment]) -> Vec<serde_json::Value> {
    images
        .iter()
        .map(|img| serde_json::json!({ "media_type": img.media_type, "data": img.data }))
        .collect()
}

/// Stream-json `content` for the persisted log. With images, content becomes a
/// block array (Claude-shaped image blocks) so the history view re-renders the
/// thumbnails; without images it stays a plain string for back-compat.
pub(super) fn log_user_content(text: &str, images: &[ImageAttachment]) -> serde_json::Value {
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
pub(super) fn log_user_record(content: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "timestamp": log_timestamp(),
    })
}

pub(super) fn log_timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(super) async fn claude_usage_capture_mode(
    db: &Db,
    claude_account_id: Option<&str>,
) -> &'static str {
    match crate::commands::stats::budget_status_for(db, "claude", claude_account_id).await {
        Ok(status) if status.source == "plan" && (status.is_warning || status.is_over) => "warning",
        _ => "normal",
    }
}

/// First prompt of a PR run started without one: the review prompt for a
/// review, a fix request for a `pr_fix` run (My PRs "Address feedback" always
/// passes its own, listing the feedback).
pub(super) fn default_pr_prompt<'a>(run_type: &str, review_prompt: &'a str) -> &'a str {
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
        let title = crate::commands::sessions::truncate(
            &prompt,
            crate::commands::sessions::TITLE_MAX_CHARS,
        );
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
        let (broker_run, ssh_access) =
            wire_broker(&app, db, &mut cmd, &payload.run_id, &project_id, &run_cwd).await?;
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
        let connectors =
            crate::commands::claude_connectors::run_connectors(db, &project_id, strict_mcp).await;
        crate::commands::claude_connectors::apply_connectors_env(&mut cmd, connectors.as_deref());
        if strict_mcp {
            crate::commands::claude_connectors::refresh_if_stale(&app, db);
        }
        if let Some(m) = &model {
            cmd.env("DEVDY_MODEL", m);
        }
        // Isolate this run to its resolved Claude account profile (clears inherited
        // auth env overrides). No-op when no managed account applies (legacy global).
        apply_claude_config_dir(
            &mut cmd,
            claude_account.as_ref().map(|a| a.config_dir.as_str()),
        );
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
        let input = child.stdin.take().map(|w| {
            SidecarInput::spawn(
                w,
                input_stall_hook(&app, &payload.run_id, &registry_arc, &log_path),
            )
        });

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
            mark_start_running(
                db,
                &payload.run_id,
                &engine,
                &model,
                &claude_account_id,
                &codex_account_id,
            ),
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
    let (broker_run, ssh_access) =
        wire_broker(&app, db, &mut cmd, &payload.run_id, &project_id, &run_cwd).await?;
    cmd.env("DEVDY_PERMISSION_MODE", &permission_mode);
    if let Some(m) = &model {
        cmd.env("DEVDY_CODEX_MODEL", m);
    }
    // Isolate this run to its Codex account's own CODEX_HOME (clears inherited
    // auth env overrides). No-op with no managed account (global `~/.codex`).
    apply_codex_home(
        &mut cmd,
        codex_account.as_ref().map(|a| a.codex_home.as_path()),
    );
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
    let input = child.stdin.take().map(|w| {
        SidecarInput::spawn(
            w,
            input_stall_hook(&app, &payload.run_id, &registry_arc, &log_path),
        )
    });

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
        mark_start_running(
            db,
            &payload.run_id,
            &engine,
            &model,
            &claude_account_id,
            &codex_account_id,
        ),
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
pub(super) async fn mark_start_running(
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
pub(super) fn abort_spawned(child: &mut tokio::process::Child) {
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
pub(super) async fn register_spawned(
    db: &Db,
    registry: &RunRegistry,
    claim: crate::runs::RunClaim,
    run_id: &str,
    mut handles: RunHandles,
    mark: impl std::future::Future<Output = Result<(), String>>,
) -> Result<bool, String> {
    let _gate = crate::runs::handover_gate(run_id).await;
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
        mark_start_running(
            &db,
            "c",
            "claude",
            &None,
            &Some("acc".into()),
            &Some("cx-ignored".into()),
        )
        .await
        .unwrap();
        mark_start_running(&db, "x", "codex", &None, &None, &Some("cx-new".into()))
            .await
            .unwrap();
        let col = |id: &'static str, col: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, Option<String>>(&format!(
                    "SELECT {col} FROM runs WHERE id = ?"
                ))
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap()
            }
        };
        assert_eq!(col("c", "claude_account_id").await.as_deref(), Some("acc"));
        assert_eq!(
            col("c", "codex_account_id").await.as_deref(),
            Some("cx-old")
        );
        assert_eq!(col("x", "claude_account_id").await.as_deref(), Some("old"));
        // A Codex start is a new thread: its account is also its origin.
        assert_eq!(
            col("x", "codex_account_id").await.as_deref(),
            Some("cx-new")
        );
        assert_eq!(
            col("x", "codex_account_origin").await.as_deref(),
            Some("cx-new")
        );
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
mod pr_prompt_tests {
    use super::default_pr_prompt;

    #[test]
    fn a_fix_run_is_never_prompted_as_a_review() {
        assert_eq!(default_pr_prompt("review_pr", "Review it"), "Review it");
        let fix = default_pr_prompt("pr_fix", "Review it");
        assert!(fix.contains("review feedback") && fix.contains("push to the same branch"));
    }
}
