//! Remote Control app settings (host feature
//! [`FEATURE_APP_SETTINGS`](crate::remote::protocol::FEATURE_APP_SETTINGS)):
//! the desktop Settings sections a browser may edit — run defaults, AI &
//! translation, usage & budget, the saved prompt library — and the paired
//! devices list.
//!
//! Only an allow-list of non-secret keys is read or written, each value
//! checked against what the desktop's own controls can produce. Engine paths
//! and extra CLI arguments are left out on purpose: they choose what the Host
//! executes. Accounts, tokens, relay and MCP settings never cross. The devices
//! list carries labels and times only — never a push endpoint or its keys.
//!
//! These settings are global, so every action needs a Controller that browses
//! every run and has the data screens ([`permitted`]). A browser may tighten
//! the run defaults but not loosen them: switching the default permission
//! mode to `bypassPermissions`, or turning strict MCP config off, is
//! desktop-only ([`remote_write_refused`]). A `set` is written in one
//! transaction; saved prompt edits are compare-and-set against the stored
//! library, so concurrent edits (another tab, the desktop) are never lost.

use std::collections::BTreeMap;

use crate::remote::command::RejectReason;
use crate::remote::handler::{
    accept, command_ack, command_ack_for, reject, send_payload, HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, PushDeviceWire, SavedPromptInfo, StreamPayload};

/// The actions, all under [`FEATURE_APP_SETTINGS`](crate::remote::protocol::FEATURE_APP_SETTINGS).
pub const ACTIONS: [&str; 7] = [
    "app_settings_get",
    "app_settings_set",
    "saved_prompt_add",
    "saved_prompt_update",
    "saved_prompt_delete",
    "saved_prompts_reorder",
    "devices_list",
];

pub fn is_action(action: &str) -> bool {
    ACTIONS.contains(&action)
}

/// Whether a session may run `action`: the app settings (and the paired
/// devices) are Host-wide, so only for a `multi_run` Controller with `data`.
pub fn permitted(action: &str, data: bool, multi_run: bool) -> bool {
    !is_action(action) || (data && multi_run)
}

/// Code of a write only the desktop may make.
pub const DESKTOP_ONLY: &str = "desktop_only";

const ENGINES: [&str; 2] = ["claude", "codex"];
const PERMISSION_MODES: [&str; 5] = [
    "default",
    "acceptEdits",
    "plan",
    "auto",
    "bypassPermissions",
];
const TRANSLATE_TARGETS: [&str; 5] = ["vi", "en", "ja", "zh", "ko"];
const TRANSLATE_STYLES: [&str; 5] = ["natural", "literal", "technical", "formal", "casual"];

/// The setting keys a Controller may read and write.
pub const KEYS: [&str; 15] = [
    "default_engine",
    "claude_model",
    "codex_model",
    "default_permission_mode",
    "mcp_strict_config",
    "translate_engine",
    "translate_model",
    "translate_target_lang",
    "translate_style",
    "slackAutoTranslate",
    "discordAutoTranslate",
    "context_warn_percent",
    "context_limit_override",
    "budget_5h_percent",
    "budget_week_percent",
];

/// The desktop's default for a key never saved (commands::settings::get_settings).
fn default_of(key: &str) -> &'static str {
    match key {
        "default_engine" | "translate_engine" => "claude",
        "default_permission_mode" => "default",
        "mcp_strict_config" | "discordAutoTranslate" => "false",
        "slackAutoTranslate" => "true",
        "translate_target_lang" => "vi",
        "translate_style" => "natural",
        "context_warn_percent" => "80",
        _ => "",
    }
}

/// '' (off / none) or a whole number in `lo..=hi`.
fn is_optional_int(v: &str, lo: u64, hi: u64) -> bool {
    v.is_empty() || v.parse::<u64>().is_ok_and(|n| (lo..=hi).contains(&n))
}

/// Whether `value` is one the desktop's control for `key` can save.
pub(crate) fn valid_value(key: &str, value: &str) -> bool {
    match key {
        "default_engine" | "translate_engine" => ENGINES.contains(&value),
        "claude_model" | "codex_model" | "translate_model" => crate::remote::is_model_id(value),
        "default_permission_mode" => PERMISSION_MODES.contains(&value),
        "mcp_strict_config" | "slackAutoTranslate" | "discordAutoTranslate" => {
            value == "true" || value == "false"
        }
        "translate_target_lang" => TRANSLATE_TARGETS.contains(&value),
        "translate_style" => TRANSLATE_STYLES.contains(&value),
        "context_warn_percent" => is_optional_int(value, 1, 100),
        "context_limit_override" => is_optional_int(value, 0, 10_000_000),
        "budget_5h_percent" | "budget_week_percent" => is_optional_int(value, 1, 100),
        _ => false,
    }
}

/// The writes a `settings` object asks for, or why it is refused: every key
/// allow-listed, every value a string the desktop could save.
pub(crate) fn parse_writes(
    raw: Option<&serde_json::Value>,
) -> Result<Vec<(String, String)>, RejectReason> {
    let obj = raw
        .and_then(|v| v.as_object())
        .ok_or(RejectReason::Malformed)?;
    if obj.is_empty() {
        return Err(RejectReason::Malformed);
    }
    let mut out = Vec::new();
    for (key, v) in obj {
        if !KEYS.contains(&key.as_str()) {
            return Err(RejectReason::NotAllowed);
        }
        let value = v.as_str().map(str::trim).ok_or(RejectReason::Malformed)?;
        if !valid_value(key, value) {
            return Err(RejectReason::Malformed);
        }
        out.push((key.clone(), value.to_string()));
    }
    Ok(out)
}

/// Whether a write loosens a safety default, which only the desktop may do:
/// `bypassPermissions` as the default permission mode, or strict MCP config
/// turned off. Re-sending the value already stored changes nothing and passes.
pub(crate) fn remote_write_refused(
    writes: &[(String, String)],
    current: &BTreeMap<String, String>,
) -> bool {
    writes.iter().any(|(key, value)| {
        let unchanged = current.get(key).is_some_and(|c| c == value);
        !unchanged
            && match key.as_str() {
                "default_permission_mode" => value == "bypassPermissions",
                "mcp_strict_config" => value == "false",
                _ => false,
            }
    })
}

/// Save every write or none.
async fn write_settings(db: &crate::db::Db, writes: &[(String, String)]) -> Result<(), String> {
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    for (key, value) in writes {
        sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
            .bind(key)
            .bind(value)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())
}

async fn current_settings(db: &crate::db::Db) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for key in KEYS {
        let v = crate::remote::get_setting(db, key)
            .await
            .unwrap_or_else(|| default_of(key).to_string());
        out.insert(key.to_string(), v);
    }
    out
}

async fn send_settings(ctx: &HandlerCtx) {
    send_payload(
        ctx,
        StreamPayload::AppSettings {
            settings: current_settings(&ctx.db).await,
        },
    )
    .await;
}

// ---- Saved prompts ----------------------------------------------------------

/// Most prompts kept, and the longest title / body.
const MAX_PROMPTS: usize = 200;
const MAX_TITLE_CHARS: usize = 200;
const MAX_BODY_CHARS: usize = 20_000;

fn valid_prompt_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The library as stored (`saved_prompts`, a JSON array of `{id,title,body}`).
async fn load_prompts(db: &crate::db::Db) -> Vec<SavedPromptInfo> {
    let raw = crate::remote::get_setting(db, "saved_prompts")
        .await
        .unwrap_or_default();
    crate::remote::forwarder::parse_saved_prompts(&raw)
}

/// The stored library's raw value (`None` = never saved).
async fn raw_prompts(db: &crate::db::Db) -> Result<Option<String>, String> {
    sqlx::query_scalar("SELECT value FROM settings WHERE key = 'saved_prompts'")
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())
}

/// Replace the library with `next` only if it is still `expected` (what the
/// edit was computed from). `Ok(false)` = someone saved it in between.
async fn swap_prompts(
    db: &crate::db::Db,
    expected: Option<&str>,
    next: &str,
) -> Result<bool, String> {
    let done = match expected {
        Some(old) => sqlx::query("UPDATE settings SET value = ? WHERE key = 'saved_prompts' AND value = ?")
            .bind(next)
            .bind(old)
            .execute(db)
            .await,
        None => sqlx::query("INSERT INTO settings (key, value) VALUES ('saved_prompts', ?) ON CONFLICT(key) DO NOTHING")
            .bind(next)
            .execute(db)
            .await,
    };
    Ok(done.map_err(|e| e.to_string())?.rows_affected() == 1)
}

/// Attempts at a saved prompt edit racing other writers.
const PROMPT_CAS_ATTEMPTS: usize = 5;

/// Apply `cmd` to the stored library with compare-and-set, re-reading and
/// re-applying when another writer got there first. `Ok(true)` = saved.
pub(crate) async fn edit_prompts(
    db: &crate::db::Db,
    cmd: &CmdPayload,
) -> Result<bool, PromptEditError> {
    for _ in 0..PROMPT_CAS_ATTEMPTS {
        let raw = raw_prompts(db).await.map_err(PromptEditError::Db)?;
        let mut prompts =
            crate::remote::forwarder::parse_saved_prompts(raw.as_deref().unwrap_or(""));
        if !apply_prompt_write(&mut prompts, cmd).map_err(PromptEditError::Refused)? {
            return Ok(false);
        }
        if swap_prompts(db, raw.as_deref(), &serialize_prompts(&prompts))
            .await
            .map_err(PromptEditError::Db)?
        {
            return Ok(true);
        }
    }
    Err(PromptEditError::Db("saved_prompts kept changing".into()))
}

#[derive(Debug, PartialEq)]
pub(crate) enum PromptEditError {
    Refused(RejectReason),
    Db(String),
}

fn serialize_prompts(prompts: &[SavedPromptInfo]) -> String {
    serde_json::Value::Array(
        prompts
            .iter()
            .map(|p| serde_json::json!({ "id": p.id, "title": p.title, "body": p.body }))
            .collect(),
    )
    .to_string()
}

/// What a prompt write does to the library; `Err` = refused (nothing saved).
/// `Ok(false)` = accepted with nothing to change (a re-sent add).
pub(crate) fn apply_prompt_write(
    prompts: &mut Vec<SavedPromptInfo>,
    cmd: &CmdPayload,
) -> Result<bool, RejectReason> {
    let id = || {
        cmd.item_id
            .as_deref()
            .or(cmd.client_msg_id.as_deref())
            .map(str::trim)
            .filter(|id| valid_prompt_id(id))
            .ok_or(RejectReason::Malformed)
    };
    let text = || -> Result<(String, String), RejectReason> {
        let title = cmd.title.as_deref().unwrap_or("").trim().to_string();
        let body = cmd.content.as_deref().unwrap_or("").to_string();
        if title.chars().count() > MAX_TITLE_CHARS || body.chars().count() > MAX_BODY_CHARS {
            return Err(RejectReason::Malformed);
        }
        if title.is_empty() && body.trim().is_empty() {
            return Err(RejectReason::Malformed);
        }
        Ok((title, body))
    };
    match cmd.action.as_str() {
        "saved_prompt_add" => {
            let id = id()?;
            let (title, body) = text()?;
            // The id is the Controller's: a re-send after a lost ack adds nothing.
            if prompts.iter().any(|p| p.id == id) {
                return Ok(false);
            }
            if prompts.len() >= MAX_PROMPTS {
                return Err(RejectReason::Malformed);
            }
            prompts.push(SavedPromptInfo {
                id: id.to_string(),
                title,
                body,
            });
            Ok(true)
        }
        "saved_prompt_update" => {
            let id = id()?;
            let (title, body) = text()?;
            let p = prompts
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or(RejectReason::NotFound)?;
            let changed = p.title != title || p.body != body;
            p.title = title;
            p.body = body;
            Ok(changed)
        }
        "saved_prompt_delete" => {
            let id = id()?;
            let before = prompts.len();
            prompts.retain(|p| p.id != id);
            if prompts.len() == before {
                return Err(RejectReason::NotFound);
            }
            Ok(true)
        }
        "saved_prompts_reorder" => {
            let order = cmd.item_ids.as_deref().ok_or(RejectReason::Malformed)?;
            let rank = |id: &str| order.iter().position(|o| o == id).unwrap_or(usize::MAX);
            // Ids the Controller does not know (added elsewhere) keep their place at the end.
            let mut next = prompts.clone();
            next.sort_by_key(|p| rank(&p.id));
            let changed = next.iter().map(|p| &p.id).ne(prompts.iter().map(|p| &p.id));
            *prompts = next;
            Ok(changed)
        }
        _ => Err(RejectReason::NotAllowed),
    }
}

async fn send_prompts(ctx: &HandlerCtx) {
    send_payload(
        ctx,
        StreamPayload::SavedPromptList {
            prompts: load_prompts(&ctx.db).await,
        },
    )
    .await;
}

// ---- Dispatch ----------------------------------------------------------------

pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    if !permitted(action, ctx.data, ctx.multi_run) {
        return refuse(ctx, cmd, RejectReason::NotAllowed).await;
    }
    match action {
        "app_settings_get" => {
            send_settings(ctx).await;
            send_prompts(ctx).await;
            done(ctx, cmd).await;
        }
        "app_settings_set" => match parse_writes(cmd.settings.as_ref()) {
            Ok(writes) => {
                if remote_write_refused(&writes, &current_settings(&ctx.db).await) {
                    return refuse_code(ctx, cmd, RejectReason::NotAllowed, DESKTOP_ONLY).await;
                }
                if let Err(e) = write_settings(&ctx.db, &writes).await {
                    return failed(ctx, cmd, "remote_app_setting_failed", &e).await;
                }
                for (key, _) in &writes {
                    crate::remote::live_lists::emit_setting_changed(&ctx.app, key);
                }
                send_settings(ctx).await;
                done(ctx, cmd).await;
            }
            Err(reason) => refuse(ctx, cmd, reason).await,
        },
        "saved_prompt_add"
        | "saved_prompt_update"
        | "saved_prompt_delete"
        | "saved_prompts_reorder" => match edit_prompts(&ctx.db, cmd).await {
            Ok(changed) => {
                if changed {
                    crate::remote::live_lists::emit_setting_changed(&ctx.app, "saved_prompts");
                }
                send_prompts(ctx).await;
                accept(ctx, action, None, None).await;
                command_ack_for(ctx, cmd, true, None, None).await;
            }
            Err(PromptEditError::Refused(reason)) => refuse(ctx, cmd, reason).await,
            Err(PromptEditError::Db(e)) => {
                failed(ctx, cmd, "remote_saved_prompts_failed", &e).await
            }
        },
        "devices_list" => match crate::remote::push::store::list(&ctx.db).await {
            Ok(subs) => {
                let devices = subs
                    .iter()
                    .map(|s| PushDeviceWire {
                        id: s.id.clone(),
                        label: s.label.clone(),
                        created_at: s.created_at.clone(),
                        last_ok_at: s.last_ok_at.clone(),
                    })
                    .collect();
                send_payload(ctx, StreamPayload::Devices { devices }).await;
                done(ctx, cmd).await;
            }
            Err(e) => failed(ctx, cmd, "remote_devices_list_failed", &e.to_string()).await,
        },
        _ => refuse(ctx, cmd, RejectReason::NotAllowed).await,
    }
}

async fn done(ctx: &HandlerCtx, cmd: &CmdPayload) {
    accept(ctx, &cmd.action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, reason: RejectReason) {
    refuse_code(ctx, cmd, reason, reason.as_str()).await;
}

/// Audited as `reason`, acked with `code`.
async fn refuse_code(ctx: &HandlerCtx, cmd: &CmdPayload, reason: RejectReason, code: &str) {
    reject(ctx, &cmd.action, None, reason).await;
    command_ack(ctx, cmd, false, Some(code)).await;
}

/// A store failure: logged on the Host, audited, `db_error` on the wire.
async fn failed(ctx: &HandlerCtx, cmd: &CmdPayload, event: &str, error: &str) {
    tracing::warn!(event = %event, error = %error);
    reject(ctx, &cmd.action, None, RejectReason::ActionFailed).await;
    command_ack(ctx, cmd, false, Some("db_error")).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cmd(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    fn prompt(id: &str) -> SavedPromptInfo {
        SavedPromptInfo {
            id: id.into(),
            title: format!("t{id}"),
            body: format!("b{id}"),
        }
    }

    #[test]
    fn only_allow_listed_keys_with_desktop_values_are_written() {
        let ok = parse_writes(Some(&json!({ "default_engine": "codex", "budget_5h_percent": "", "context_warn_percent": "75" })))
            .unwrap();
        assert_eq!(ok.len(), 3);
        // Engine paths / extra args choose what the Host runs: never from a browser.
        for key in [
            "claude_path",
            "codex_path",
            "extra_args",
            "language",
            "saved_prompts",
            "relay_token",
        ] {
            assert_eq!(
                parse_writes(Some(&json!({ key: "x" }))),
                Err(RejectReason::NotAllowed),
                "{key}"
            );
        }
        for (key, bad) in [
            ("default_engine", "gpt"),
            ("default_permission_mode", "yolo"),
            ("mcp_strict_config", "yes"),
            ("context_warn_percent", "101"),
            ("budget_week_percent", "0"),
            ("claude_model", "opus; rm -rf /"),
            ("translate_target_lang", "fr"),
            ("slackAutoTranslate", "on"),
        ] {
            assert_eq!(
                parse_writes(Some(&json!({ key: bad }))),
                Err(RejectReason::Malformed),
                "{key}={bad}"
            );
        }
        assert_eq!(
            parse_writes(Some(&json!({ "default_engine": 1 }))),
            Err(RejectReason::Malformed)
        );
        assert_eq!(parse_writes(Some(&json!({}))), Err(RejectReason::Malformed));
        assert_eq!(parse_writes(None), Err(RejectReason::Malformed));
    }

    #[test]
    fn app_settings_need_multi_run_and_data() {
        for a in ACTIONS {
            assert!(
                !permitted(a, true, false),
                "{a} on a link pinned to one run"
            );
            assert!(!permitted(a, false, true), "{a} without the data screens");
            assert!(permitted(a, true, true), "{a}");
        }
        assert!(
            permitted("list_runs", false, false),
            "other actions are not this gate's"
        );
    }

    fn current(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn writes(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_browser_cannot_loosen_the_safety_defaults() {
        let safe = current(&[
            ("default_permission_mode", "default"),
            ("mcp_strict_config", "true"),
        ]);
        assert!(remote_write_refused(
            &writes(&[("default_permission_mode", "bypassPermissions")]),
            &safe
        ));
        assert!(remote_write_refused(
            &writes(&[("mcp_strict_config", "false")]),
            &safe
        ));
        // Mixed with an allowed change: the whole set is refused.
        assert!(remote_write_refused(
            &writes(&[
                ("budget_5h_percent", "50"),
                ("default_permission_mode", "bypassPermissions")
            ]),
            &safe
        ));
        // Tightening, budgets and other modes are fine.
        for ok in [
            writes(&[("mcp_strict_config", "true")]),
            writes(&[("default_permission_mode", "plan")]),
            writes(&[("budget_5h_percent", "50"), ("budget_week_percent", "")]),
        ] {
            assert!(!remote_write_refused(&ok, &safe), "{ok:?}");
        }
        // Echoing what the desktop already set changes nothing.
        let loose = current(&[
            ("default_permission_mode", "bypassPermissions"),
            ("mcp_strict_config", "false"),
        ]);
        assert!(!remote_write_refused(
            &writes(&[
                ("default_permission_mode", "bypassPermissions"),
                ("mcp_strict_config", "false")
            ]),
            &loose
        ));
    }

    async fn db() -> crate::db::Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        db
    }

    #[tokio::test]
    async fn a_settings_write_is_one_transaction() {
        let db = db().await;
        write_settings(
            &db,
            &writes(&[("budget_5h_percent", "40"), ("context_warn_percent", "70")]),
        )
        .await
        .unwrap();
        assert_eq!(
            crate::remote::get_setting(&db, "budget_5h_percent")
                .await
                .as_deref(),
            Some("40")
        );
        // A statement failing mid-way (a trigger aborts it) leaves nothing half-written.
        sqlx::query("CREATE TRIGGER no_week BEFORE INSERT ON settings WHEN NEW.key = 'budget_week_percent' \
                     BEGIN SELECT RAISE(ABORT, 'nope'); END")
            .execute(&db)
            .await
            .unwrap();
        assert!(write_settings(
            &db,
            &writes(&[("budget_5h_percent", "90"), ("budget_week_percent", "10")])
        )
        .await
        .is_err());
        assert_eq!(
            crate::remote::get_setting(&db, "budget_5h_percent")
                .await
                .as_deref(),
            Some("40"),
            "rolled back"
        );
    }

    #[tokio::test]
    async fn prompt_edits_are_compare_and_set() {
        let db = db().await;
        let add = |id: &str| {
            cmd(
                json!({ "kind": "cmd", "action": "saved_prompt_add", "item_id": id, "title": id, "content": "b" }),
            )
        };
        assert_eq!(edit_prompts(&db, &add("a")).await, Ok(true));
        // A stale base never overwrites.
        assert!(!swap_prompts(&db, Some("[]"), "[]").await.unwrap());
        assert!(
            !swap_prompts(&db, None, "[]").await.unwrap(),
            "a library exists already"
        );
        // Edits racing each other all land.
        let (cb, cc, cd) = (add("b"), add("c"), add("d"));
        let (b, c, d) = tokio::join!(
            edit_prompts(&db, &cb),
            edit_prompts(&db, &cc),
            edit_prompts(&db, &cd)
        );
        assert_eq!((b, c, d), (Ok(true), Ok(true), Ok(true)));
        let mut ids: Vec<String> = load_prompts(&db).await.into_iter().map(|p| p.id).collect();
        ids.sort();
        assert_eq!(ids, ["a", "b", "c", "d"]);
        assert_eq!(
            edit_prompts(&db, &add("a")).await,
            Ok(false),
            "a re-sent add"
        );
        let gone = cmd(json!({ "kind": "cmd", "action": "saved_prompt_delete", "item_id": "zz" }));
        assert_eq!(
            edit_prompts(&db, &gone).await,
            Err(PromptEditError::Refused(RejectReason::NotFound))
        );
    }

    #[test]
    fn every_key_has_a_valid_default() {
        for key in KEYS {
            let d = default_of(key);
            assert!(valid_value(key, d), "{key}");
        }
    }

    #[test]
    fn prompt_add_is_idempotent_on_its_id() {
        let mut list = vec![prompt("a")];
        let add = cmd(
            json!({ "kind": "cmd", "action": "saved_prompt_add", "item_id": "b", "title": "T", "content": "B" }),
        );
        assert_eq!(apply_prompt_write(&mut list, &add), Ok(true));
        assert_eq!(
            apply_prompt_write(&mut list, &add),
            Ok(false),
            "a re-send adds nothing"
        );
        assert_eq!(list.len(), 2);
        let blank = cmd(
            json!({ "kind": "cmd", "action": "saved_prompt_add", "item_id": "c", "title": " ", "content": "" }),
        );
        assert_eq!(
            apply_prompt_write(&mut list, &blank),
            Err(RejectReason::Malformed)
        );
        let bad_id = cmd(
            json!({ "kind": "cmd", "action": "saved_prompt_add", "item_id": "../x", "content": "B" }),
        );
        assert_eq!(
            apply_prompt_write(&mut list, &bad_id),
            Err(RejectReason::Malformed)
        );
    }

    #[test]
    fn prompt_update_delete_and_reorder() {
        let mut list = vec![prompt("a"), prompt("b"), prompt("c")];
        let up = cmd(
            json!({ "kind": "cmd", "action": "saved_prompt_update", "item_id": "b", "title": "New", "content": "Body" }),
        );
        assert_eq!(apply_prompt_write(&mut list, &up), Ok(true));
        assert_eq!(
            (list[1].title.as_str(), list[1].body.as_str()),
            ("New", "Body")
        );
        let gone = cmd(
            json!({ "kind": "cmd", "action": "saved_prompt_update", "item_id": "z", "content": "x" }),
        );
        assert_eq!(
            apply_prompt_write(&mut list, &gone),
            Err(RejectReason::NotFound)
        );
        let order = cmd(
            json!({ "kind": "cmd", "action": "saved_prompts_reorder", "item_ids": ["c", "a"] }),
        );
        assert_eq!(apply_prompt_write(&mut list, &order), Ok(true));
        assert_eq!(
            list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["c", "a", "b"],
            "unknown ids keep the end"
        );
        let del = cmd(json!({ "kind": "cmd", "action": "saved_prompt_delete", "item_id": "a" }));
        assert_eq!(apply_prompt_write(&mut list, &del), Ok(true));
        assert_eq!(
            apply_prompt_write(&mut list, &del),
            Err(RejectReason::NotFound)
        );
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn the_library_round_trips_through_its_setting() {
        let list = vec![
            prompt("a"),
            SavedPromptInfo {
                id: "b".into(),
                title: "".into(),
                body: "only body".into(),
            },
        ];
        assert_eq!(
            crate::remote::forwarder::parse_saved_prompts(&serialize_prompts(&list)),
            list
        );
    }

    #[test]
    fn a_device_never_carries_its_endpoint_or_keys() {
        let v = serde_json::to_value(StreamPayload::Devices {
            devices: vec![PushDeviceWire {
                id: "d".into(),
                label: "Phone".into(),
                created_at: "c".into(),
                last_ok_at: None,
            }],
        })
        .unwrap();
        let s = v.to_string();
        for secret in ["endpoint", "p256dh", "auth", "vapid"] {
            assert!(!s.contains(secret), "{secret} leaked: {s}");
        }
        assert_eq!(v["kind"], "devices");
    }
}
