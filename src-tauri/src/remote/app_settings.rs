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

use std::collections::BTreeMap;

use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, command_ack_for, reject, send_payload, HandlerCtx};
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

const ENGINES: [&str; 2] = ["claude", "codex"];
const PERMISSION_MODES: [&str; 5] = ["default", "acceptEdits", "plan", "auto", "bypassPermissions"];
const TRANSLATE_TARGETS: [&str; 5] = ["vi", "en", "ja", "zh", "ko"];
const TRANSLATE_STYLES: [&str; 5] = ["natural", "literal", "technical", "formal", "casual"];

/// The setting keys a Controller may read and write.
pub const KEYS: [&str; 13] = [
    "default_engine",
    "claude_model",
    "codex_model",
    "default_permission_mode",
    "mcp_strict_config",
    "translate_engine",
    "translate_model",
    "translate_target_lang",
    "translate_style",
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
        "mcp_strict_config" => "false",
        "translate_target_lang" => "vi",
        "translate_style" => "natural",
        "context_warn_percent" => "80",
        _ => "",
    }
}

/// A model id as the selects produce it ('' = the engine's default).
fn is_model_id(v: &str) -> bool {
    v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || "._-[]:/".contains(c))
}

/// '' (off / none) or a whole number in `lo..=hi`.
fn is_optional_int(v: &str, lo: u64, hi: u64) -> bool {
    v.is_empty() || v.parse::<u64>().is_ok_and(|n| (lo..=hi).contains(&n))
}

/// Whether `value` is one the desktop's control for `key` can save.
pub(crate) fn valid_value(key: &str, value: &str) -> bool {
    match key {
        "default_engine" | "translate_engine" => ENGINES.contains(&value),
        "claude_model" | "codex_model" | "translate_model" => is_model_id(value),
        "default_permission_mode" => PERMISSION_MODES.contains(&value),
        "mcp_strict_config" => value == "true" || value == "false",
        "translate_target_lang" => TRANSLATE_TARGETS.contains(&value),
        "translate_style" => TRANSLATE_STYLES.contains(&value),
        "context_warn_percent" => is_optional_int(value, 1, 100) && !value.is_empty(),
        "context_limit_override" => is_optional_int(value, 0, 10_000_000),
        "budget_5h_percent" | "budget_week_percent" => is_optional_int(value, 1, 100),
        _ => false,
    }
}

/// The writes a `settings` object asks for, or why it is refused: every key
/// allow-listed, every value a string the desktop could save.
pub(crate) fn parse_writes(raw: Option<&serde_json::Value>) -> Result<Vec<(String, String)>, RejectReason> {
    let obj = raw.and_then(|v| v.as_object()).ok_or(RejectReason::Malformed)?;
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

async fn current_settings(db: &crate::db::Db) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for key in KEYS {
        let v = crate::remote::get_setting(db, key).await.unwrap_or_else(|| default_of(key).to_string());
        out.insert(key.to_string(), v);
    }
    out
}

async fn send_settings(ctx: &HandlerCtx) {
    send_payload(ctx, StreamPayload::AppSettings { settings: current_settings(&ctx.db).await }).await;
}

// ---- Saved prompts ----------------------------------------------------------

/// Most prompts kept, and the longest title / body.
const MAX_PROMPTS: usize = 200;
const MAX_TITLE_CHARS: usize = 200;
const MAX_BODY_CHARS: usize = 20_000;

fn valid_prompt_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The library as stored (`saved_prompts`, a JSON array of `{id,title,body}`).
async fn load_prompts(db: &crate::db::Db) -> Vec<SavedPromptInfo> {
    let raw = crate::remote::get_setting(db, "saved_prompts").await.unwrap_or_default();
    crate::remote::forwarder::parse_saved_prompts(&raw)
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
pub(crate) fn apply_prompt_write(prompts: &mut Vec<SavedPromptInfo>, cmd: &CmdPayload) -> Result<bool, RejectReason> {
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
            prompts.push(SavedPromptInfo { id: id.to_string(), title, body });
            Ok(true)
        }
        "saved_prompt_update" => {
            let id = id()?;
            let (title, body) = text()?;
            let p = prompts.iter_mut().find(|p| p.id == id).ok_or(RejectReason::NotFound)?;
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
    send_payload(ctx, StreamPayload::SavedPromptList { prompts: load_prompts(&ctx.db).await }).await;
}

// ---- Dispatch ----------------------------------------------------------------

pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    match action {
        "app_settings_get" => {
            send_settings(ctx).await;
            send_prompts(ctx).await;
            done(ctx, cmd).await;
        }
        "app_settings_set" => match parse_writes(cmd.settings.as_ref()) {
            Ok(writes) => {
                for (key, value) in &writes {
                    if let Err(e) = crate::commands::settings::set_setting(&ctx.db, key, value).await {
                        tracing::warn!(event = "remote_app_setting_failed", key = %key, error = %e);
                        command_ack(ctx, cmd, false, Some("db_error")).await;
                        return;
                    }
                    crate::remote::live_lists::emit_setting_changed(&ctx.app, key);
                }
                send_settings(ctx).await;
                done(ctx, cmd).await;
            }
            Err(reason) => refuse(ctx, cmd, reason).await,
        },
        "saved_prompt_add" | "saved_prompt_update" | "saved_prompt_delete" | "saved_prompts_reorder" => {
            let mut prompts = load_prompts(&ctx.db).await;
            match apply_prompt_write(&mut prompts, cmd) {
                Ok(changed) => {
                    if changed {
                        let json = serialize_prompts(&prompts);
                        if let Err(e) = crate::commands::settings::set_setting(&ctx.db, "saved_prompts", &json).await {
                            tracing::warn!(event = "remote_saved_prompts_failed", error = %e);
                            command_ack(ctx, cmd, false, Some("db_error")).await;
                            return;
                        }
                        crate::remote::live_lists::emit_setting_changed(&ctx.app, "saved_prompts");
                    }
                    send_prompts(ctx).await;
                    accept(ctx, action, None, None).await;
                    command_ack_for(ctx, cmd, true, None, None).await;
                }
                Err(reason) => refuse(ctx, cmd, reason).await,
            }
        }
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
            Err(e) => {
                tracing::warn!(event = "remote_devices_list_failed", error = %e);
                command_ack(ctx, cmd, false, Some("db_error")).await;
            }
        },
        _ => refuse(ctx, cmd, RejectReason::NotAllowed).await,
    }
}

async fn done(ctx: &HandlerCtx, cmd: &CmdPayload) {
    accept(ctx, &cmd.action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, reason: RejectReason) {
    reject(ctx, &cmd.action, None, reason).await;
    command_ack(ctx, cmd, false, Some(reason.as_str())).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cmd(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    fn prompt(id: &str) -> SavedPromptInfo {
        SavedPromptInfo { id: id.into(), title: format!("t{id}"), body: format!("b{id}") }
    }

    #[test]
    fn only_allow_listed_keys_with_desktop_values_are_written() {
        let ok = parse_writes(Some(&json!({ "default_engine": "codex", "budget_5h_percent": "", "context_warn_percent": "75" })))
            .unwrap();
        assert_eq!(ok.len(), 3);
        // Engine paths / extra args choose what the Host runs: never from a browser.
        for key in ["claude_path", "codex_path", "extra_args", "language", "saved_prompts", "relay_token"] {
            assert_eq!(parse_writes(Some(&json!({ key: "x" }))), Err(RejectReason::NotAllowed), "{key}");
        }
        for (key, bad) in [
            ("default_engine", "gpt"),
            ("default_permission_mode", "yolo"),
            ("mcp_strict_config", "yes"),
            ("context_warn_percent", ""),
            ("context_warn_percent", "101"),
            ("budget_week_percent", "0"),
            ("claude_model", "opus; rm -rf /"),
            ("translate_target_lang", "fr"),
        ] {
            assert_eq!(parse_writes(Some(&json!({ key: bad }))), Err(RejectReason::Malformed), "{key}={bad}");
        }
        assert_eq!(parse_writes(Some(&json!({ "default_engine": 1 }))), Err(RejectReason::Malformed));
        assert_eq!(parse_writes(Some(&json!({}))), Err(RejectReason::Malformed));
        assert_eq!(parse_writes(None), Err(RejectReason::Malformed));
    }

    #[test]
    fn every_key_has_a_valid_default() {
        for key in KEYS {
            let d = default_of(key);
            assert!(d.is_empty() && key != "context_warn_percent" || valid_value(key, d), "{key}");
        }
    }

    #[test]
    fn prompt_add_is_idempotent_on_its_id() {
        let mut list = vec![prompt("a")];
        let add = cmd(json!({ "kind": "cmd", "action": "saved_prompt_add", "item_id": "b", "title": "T", "content": "B" }));
        assert_eq!(apply_prompt_write(&mut list, &add), Ok(true));
        assert_eq!(apply_prompt_write(&mut list, &add), Ok(false), "a re-send adds nothing");
        assert_eq!(list.len(), 2);
        let blank = cmd(json!({ "kind": "cmd", "action": "saved_prompt_add", "item_id": "c", "title": " ", "content": "" }));
        assert_eq!(apply_prompt_write(&mut list, &blank), Err(RejectReason::Malformed));
        let bad_id = cmd(json!({ "kind": "cmd", "action": "saved_prompt_add", "item_id": "../x", "content": "B" }));
        assert_eq!(apply_prompt_write(&mut list, &bad_id), Err(RejectReason::Malformed));
    }

    #[test]
    fn prompt_update_delete_and_reorder() {
        let mut list = vec![prompt("a"), prompt("b"), prompt("c")];
        let up = cmd(json!({ "kind": "cmd", "action": "saved_prompt_update", "item_id": "b", "title": "New", "content": "Body" }));
        assert_eq!(apply_prompt_write(&mut list, &up), Ok(true));
        assert_eq!((list[1].title.as_str(), list[1].body.as_str()), ("New", "Body"));
        let gone = cmd(json!({ "kind": "cmd", "action": "saved_prompt_update", "item_id": "z", "content": "x" }));
        assert_eq!(apply_prompt_write(&mut list, &gone), Err(RejectReason::NotFound));
        let order = cmd(json!({ "kind": "cmd", "action": "saved_prompts_reorder", "item_ids": ["c", "a"] }));
        assert_eq!(apply_prompt_write(&mut list, &order), Ok(true));
        assert_eq!(list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "a", "b"], "unknown ids keep the end");
        let del = cmd(json!({ "kind": "cmd", "action": "saved_prompt_delete", "item_id": "a" }));
        assert_eq!(apply_prompt_write(&mut list, &del), Ok(true));
        assert_eq!(apply_prompt_write(&mut list, &del), Err(RejectReason::NotFound));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn the_library_round_trips_through_its_setting() {
        let list = vec![prompt("a"), SavedPromptInfo { id: "b".into(), title: "".into(), body: "only body".into() }];
        assert_eq!(crate::remote::forwarder::parse_saved_prompts(&serialize_prompts(&list)), list);
    }

    #[test]
    fn a_device_never_carries_its_endpoint_or_keys() {
        let v = serde_json::to_value(StreamPayload::Devices {
            devices: vec![PushDeviceWire { id: "d".into(), label: "Phone".into(), created_at: "c".into(), last_ok_at: None }],
        })
        .unwrap();
        let s = v.to_string();
        for secret in ["endpoint", "p256dh", "auth", "vapid"] {
            assert!(!s.contains(secret), "{secret} leaked: {s}");
        }
        assert_eq!(v["kind"], "devices");
    }
}
