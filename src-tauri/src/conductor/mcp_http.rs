//! Loopback Streamable-HTTP MCP server exposing the `session_*` control tools to
//! conductor runs. Hand-rolled JSON-RPC 2.0 over a single `POST /mcp` endpoint,
//! served by axum on 127.0.0.1 only. Every request must carry the conductor's
//! bearer token; tools are scoped to workers that conductor spawned.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::{Duration, Instant};
use tauri::AppHandle;

use super::{tools, ConductorState};

const PROTOCOL_VERSION: &str = "2025-06-18";

/// How often the streaming `session_wait` emits a `notifications/progress` while a
/// worker is still running. Each progress message keeps the client's tool-call
/// alive (per MCP, progress resets the call timeout) and carries live status so
/// the conductor — and the UI — can track the wait instead of it silently timing
/// out. Must be comfortably below any client tool timeout.
const PROGRESS_INTERVAL_MS: u64 = 15_000;

#[derive(Clone)]
pub struct HttpState {
    pub app: AppHandle,
    pub conductor: ConductorState,
}

/// Start the loopback MCP server on an ephemeral port and record it in
/// `ConductorState`. Runs for the app's lifetime.
pub async fn start(app: AppHandle, conductor: ConductorState) -> std::io::Result<()> {
    let app_for_wake = app.clone();
    let state = HttpState {
        app,
        conductor: conductor.clone(),
    };
    let router = Router::new()
        .route(
            "/mcp",
            post(handle_post).get(handle_get).delete(handle_delete),
        )
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    conductor.set_port(port);
    tracing::info!(event = "conductor_mcp_listening", port = port);

    // Wake consumer: the sidecar drain pushes every finished run's id here (a plain
    // channel send); this task performs the resume/slot-release off the drain's
    // call stack, breaking the drain → resume_run → drain type cycle.
    {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        conductor.set_wake_sender(tx);
        let app = app_for_wake;
        tokio::spawn(async move {
            while let Some(run_id) = rx.recv().await {
                tools::on_run_finished(&app, &run_id).await;
            }
        });
    }

    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            tracing::error!(event = "conductor_mcp_serve_failed", error = %e);
        }
    });
    Ok(())
}

/// Streamable HTTP: the client opens a GET for a server->client SSE stream. We
/// don't push server-initiated messages, so decline it; the SDK tolerates 405.
async fn handle_get() -> Response {
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

/// Session teardown (DELETE) — we keep no HTTP session state, so just ack.
async fn handle_delete() -> Response {
    StatusCode::OK.into_response()
}

async fn handle_post(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    // ---- auth: bearer token -> conductor run id -----------------------------
    let token = bearer(&headers);
    let conductor_run_id = match token.and_then(|t| state.conductor.resolve_token(&t)) {
        Some(id) => id,
        None => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "invalid or missing session token" })),
            )
                .into_response()
        }
    };

    // A JSON-RPC notification (no `id`) gets no response body.
    let id = body.get("id").cloned();
    let method = body.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or(Value::Null);

    if id.is_none() {
        // notifications/initialized, notifications/cancelled, etc.
        return StatusCode::ACCEPTED.into_response();
    }
    let id = id.unwrap();

    // `session_wait` can block for minutes. Serve it as an SSE stream that emits
    // periodic progress (keeping the client's tool call alive) and finally the
    // JSON-RPC result — instead of a single response the client aborts with "The
    // operation timed out." before it ever sees the real `waited_ms`.
    if method == "tools/call" && params.get("name").and_then(|n| n.as_str()) == Some("session_wait")
    {
        return session_wait_stream(&state, &conductor_run_id, id, &params).await;
    }

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(PROTOCOL_VERSION),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "conductor", "version": "0.1.0" },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_specs() })),
        "tools/call" => handle_tools_call(&state, &conductor_run_id, &params).await,
        other => Err(rpc_error(-32601, &format!("method not found: {}", other))),
    };

    let payload = match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err(err) => json!({ "jsonrpc": "2.0", "id": id, "error": err }),
    };
    (StatusCode::OK, Json(payload)).into_response()
}

/// Dispatch a `tools/call` to the matching handler, wrapping the structured
/// result in MCP `content` blocks. Tool-level failures come back as
/// `{ isError: true }` (per MCP) rather than a JSON-RPC error, so the model can
/// read and react to them.
async fn handle_tools_call(
    state: &HttpState,
    conductor_run_id: &str,
    params: &Value,
) -> Result<Value, Value> {
    let name = params
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or_else(|| rpc_error(-32602, "missing tool name"))?;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));

    let outcome = tools::dispatch(state, conductor_run_id, name, args).await;
    Ok(match outcome {
        Ok(value) => tool_result_ok(value),
        Err(msg) => tool_result_err(&msg),
    })
}

/// Wrap a successful tool payload in MCP `content` blocks.
fn tool_result_ok(value: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": value.to_string() }],
        "isError": false,
    })
}

/// Wrap a tool-level failure as an MCP `{ isError: true }` result (not a JSON-RPC
/// error) so the model can read and react to it. An engine failure (managed
/// claude / codex / node missing, installing…) keeps its structure:
/// `{ "error": { code, engine, message } }`.
fn tool_result_err(msg: &str) -> Value {
    let error = crate::runs::sidecar::parse_engine_error(msg)
        .or_else(|| memory_pressure_error(msg))
        .unwrap_or_else(|| json!(msg));
    json!({
        "content": [{ "type": "text", "text": json!({ "error": error }).to_string() }],
        "isError": true,
    })
}

/// A spawn refused for memory pressure keeps its structure too:
/// `{ code: "memory_pressure", level, message }`.
fn memory_pressure_error(msg: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(msg).ok()?;
    (v.get("code")?.as_str()? == tools::MEMORY_PRESSURE).then_some(v)
}

/// Stream a `session_wait` call as Server-Sent Events: emit `notifications/progress`
/// every `PROGRESS_INTERVAL_MS` while workers run, then the final JSON-RPC result,
/// then close. Keeps the client's tool call alive through long waits and delivers
/// the real `waited_ms`/`waited_human` instead of a client-side timeout.
async fn session_wait_stream(
    state: &HttpState,
    conductor_run_id: &str,
    id: Value,
    params: &Value,
) -> Response {
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    // The client's progress token (if any) must be echoed on every progress
    // notification so the client can correlate it with this call.
    let progress_token = params
        .get("_meta")
        .and_then(|m| m.get("progressToken"))
        .cloned();

    // Resolve ids up front so a bad request fails fast as a one-shot result.
    let ids = match tools::resolve_wait_ids(state, conductor_run_id, &args).await {
        Ok(ids) => ids,
        Err(msg) => {
            let payload = json!({ "jsonrpc": "2.0", "id": id, "result": tool_result_err(&msg) });
            return one_shot_sse(payload);
        }
    };
    let timeout_ms = tools::wait_timeout_ms(&args);

    struct WaitState {
        state: HttpState,
        conductor_run_id: String,
        ids: Vec<String>,
        id: Value,
        progress_token: Option<Value>,
        timeout_ms: u64,
        started: Instant,
        deadline: Instant,
        done: bool,
        notify: std::sync::Arc<tokio::sync::Notify>,
    }

    let started = Instant::now();
    let notify = state.conductor.run_finished_notify.clone();
    let init = WaitState {
        state: state.clone(),
        conductor_run_id: conductor_run_id.to_string(),
        ids,
        id,
        progress_token,
        timeout_ms,
        started,
        deadline: started + Duration::from_millis(timeout_ms),
        done: false,
        notify,
    };

    let stream = futures_util::stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        let tick_start = Instant::now();
        loop {
            // Pre-arm before the snapshot: a finish arriving during
            // wait_snapshot is still delivered when we reach the select.
            let n = st.notify.clone();
            let notified = n.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let (done, pending) = match tools::wait_snapshot(
                &st.state,
                &st.conductor_run_id,
                &st.ids,
            )
            .await
            {
                Ok(snap) => snap,
                Err(msg) => {
                    st.done = true;
                    let payload =
                        json!({ "jsonrpc": "2.0", "id": st.id, "result": tool_result_err(&msg) });
                    let ev = Event::default().data(payload.to_string());
                    return Some((Ok::<_, Infallible>(ev), st));
                }
            };
            let now = Instant::now();
            // Terminal: everyone idle, or the wait ceiling reached.
            if pending.is_empty() || now >= st.deadline {
                st.done = true;
                let waited_ms = st.started.elapsed().as_millis() as u64;
                let result = tools::build_wait_result(done, pending, waited_ms);
                let payload =
                    json!({ "jsonrpc": "2.0", "id": st.id, "result": tool_result_ok(result) });
                let ev = Event::default().data(payload.to_string());
                return Some((Ok(ev), st));
            }
            // Time to heartbeat: emit a progress notification and yield so the
            // client keeps the call alive.
            if now.duration_since(tick_start) >= Duration::from_millis(PROGRESS_INTERVAL_MS) {
                let waited_ms = st.started.elapsed().as_millis() as u64;
                let mut progress = json!({
                    "progress": waited_ms,
                    "total": st.timeout_ms,
                    "message": format!(
                        "{} worker(s) still running — {} elapsed",
                        pending.len(),
                        tools::format_waited(waited_ms)
                    ),
                });
                if let Some(tok) = &st.progress_token {
                    progress["progressToken"] = tok.clone();
                }
                let payload = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": progress,
                });
                let ev = Event::default().data(payload.to_string());
                return Some((Ok(ev), st));
            }
            // Wake immediately when any run finishes; fall back to 5 s safety poll.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                _ = &mut notified => {}
            }
        }
    });

    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// A single JSON-RPC message delivered as a one-event SSE stream (used for
/// fail-fast errors on the streaming endpoint).
fn one_shot_sse(payload: Value) -> Response {
    let stream = futures_util::stream::once(async move {
        Ok::<_, Infallible>(Event::default().data(payload.to_string()))
    });
    Sse::new(stream).into_response()
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(|s| s.trim().to_string())
}

fn rpc_error(code: i64, message: &str) -> Value {
    json!({ "code": code, "message": message })
}

/// Static tool schema advertised via `tools/list`.
fn tool_specs() -> Value {
    json!([
        {
            "name": "session_spawn",
            "description": "Spawn a new worker session to do a piece of the work. Returns { worker_id }. Each worker costs roughly 200+ MB of RAM. Under macOS memory pressure the result carries `memory_warning` (pressure level, available RAM, live / idle runs): tell the human. Under critical pressure the spawn is refused with error code `memory_pressure`: don't retry in a loop — wait for workers to finish or cancel some, or pass `force: true` only if the human explicitly wants it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "role_label": { "type": "string", "description": "Short label for this worker's role, e.g. 'implementer'." },
                    "prompt": { "type": "string", "description": "The worker's first task message. Optional with `pr` (default: the PR Inbox's review prompt) or `mention` (default: the Mentions' \"Check with AI\" prompt; the mention itself is always appended)." },
                    "instruction": { "type": "string", "description": "Optional role/system framing appended to the worker's system prompt." },
                    "engine": { "type": "string", "enum": ["claude", "codex"], "description": "Engine for the worker. Omit to take the engine of `model`, or else the default engine from Settings. Fixed for the worker's lifetime." },
                    "model": { "type": "string", "description": "Optional model id to pin on the worker (see session_models). Must belong to the worker's engine (a mismatch with `engine` is refused); without `engine`, a known model id picks its engine. Omit to follow the Settings model of the engine. The result's `model` is the one the worker actually runs on." },
                    "permission_mode": { "type": "string", "enum": ["default", "acceptEdits", "bypassPermissions", "plan"], "description": "Worker permission mode. Defaults to the project's default; the human answers any prompts in the permission drawer." },
                    "todo_id": { "type": "string", "description": "Devdy todo the worker works on: runs in the todo's project, links the todo and keeps its status in step." },
                    "pr": { "type": "string", "description": "GitHub PR to review (URL or owner/repo#number, e.g. from pr_inbox_list). The worker becomes that PR's review session: it runs in the project tracking the repo with the PR fetched into its task file, and the PR Inbox shows it as under review. A worker without `todo_id` / `pr` / `mention` whose prompt names exactly one PR of the PR Inbox (link or owner/repo#number) gets this too. One PR per worker: a worker given several PRs is linked to none. Not with `todo_id` / `mention`." },
                    "mention": { "type": "string", "description": "GitHub mention to work on: its `key` from mentions_list (or owner/repo#number when only one listed mention is there). The worker becomes that mention's \"Check with AI\" session: it runs in the project tracking the repo with the issue / PR fetched into its task file, and GitHub Mentions shows it linked. Not with `todo_id` / `pr`." },
                    "project": { "type": "string", "description": "Project id or name to run the worker in, or a tracked GitHub repo (owner/repo) for the project tracking it (default: the todo's project, else yours)." },
                    "worktree": { "type": "boolean", "description": "Run in a fresh git worktree of the project (own branch from the latest remote base) so workers can edit one repo in parallel." },
                    "force": { "type": "boolean", "description": "Spawn even under critical memory pressure (otherwise refused with `memory_pressure`). Only when the human explicitly asks for it." }
                },
                "required": []
            }
        },
        {
            "name": "session_list",
            "description": "List all workers you have spawned and their current status.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "session_poll",
            "description": "Instant status of the given workers (or all yours if omitted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_ids": { "type": "array", "items": { "type": "string" } }
                }
            }
        },
        {
            "name": "session_wait",
            "description": "Block until the given workers finish their current turn (status != running) or timeout_ms elapses. Streams progress while it waits (kept alive, not aborted) and always returns real data. The result's `waited_human` (e.g. \"1m 3s\") and `waited_ms` are how long THIS call actually blocked — quote `waited_human` verbatim as the wait time. NEVER report timeout_ms (the ceiling you asked for); doing so is what turns a 1-minute wait into a false \"10 minutes\". If it returns `timed_out: true`, the workers are still running — end your turn and the auto-resume will wake you when one finishes, or use session_poll to track them.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_ids": { "type": "array", "items": { "type": "string" } },
                    "timeout_ms": { "type": "integer", "description": "Max wait in ms (default 120000, capped at 600000)." }
                },
                "required": ["worker_ids"]
            }
        },
        {
            "name": "session_read",
            "description": "Read a worker's latest assistant reply (its result for the last turn).",
            "inputSchema": {
                "type": "object",
                "properties": { "worker_id": { "type": "string" } },
                "required": ["worker_id"]
            }
        },
        {
            "name": "session_send",
            "description": "Give a worker a follow-up turn with new instructions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["worker_id", "text"]
            }
        },
        {
            "name": "session_cancel",
            "description": "Cancel a worker's currently running turn.",
            "inputSchema": {
                "type": "object",
                "properties": { "worker_id": { "type": "string" } },
                "required": ["worker_id"]
            }
        },
        {
            "name": "session_models",
            "description": "List the model ids a worker can be pinned to, per engine, with the default engine workers run on and each engine's default model (all from Settings).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "session_update",
            "description": "Pin (or unpin) the model of a worker. Takes effect from its next turn (session_send); a running turn keeps the model it started with. The worker's engine cannot change.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": { "type": "string" },
                    "model": { "type": "string", "description": "Model id to pin (see session_models); must belong to the worker's engine. \"default\" or \"\" = unpin, i.e. follow the Settings model." }
                },
                "required": ["worker_id", "model"]
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_failures_keep_their_code() {
        let err = crate::runs::sidecar::engine_error(crate::engines::EngineError::Missing {
            engine: crate::engines::Engine::Codex,
            version: "0.177.4".into(),
        });
        let v = tool_result_err(&err);
        assert_eq!(v["isError"], true);
        let body: Value = serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "engine_missing");
        assert_eq!(body["error"]["engine"], "codex");

        let plain = tool_result_err("worker cap reached");
        let body: Value =
            serde_json::from_str(plain["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"], "worker cap reached");
    }

    #[test]
    fn memory_pressure_refusals_keep_their_code() {
        let err =
            json!({ "code": "memory_pressure", "level": "critical", "message": "m" }).to_string();
        let v = tool_result_err(&err);
        let body: Value = serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "memory_pressure");
        assert_eq!(body["error"]["level"], "critical");
        // Other JSON-looking messages stay plain strings.
        let other = tool_result_err(r#"{"code":"x","message":"m"}"#);
        let body: Value =
            serde_json::from_str(other["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(body["error"].is_string());
        // The schema documents the override and the outcomes.
        let spawn = &tool_specs()[0];
        assert!(spawn["inputSchema"]["properties"]["force"].is_object());
        let desc = spawn["description"].as_str().unwrap();
        assert!(desc.contains("memory_warning") && desc.contains("memory_pressure"));
    }
}
