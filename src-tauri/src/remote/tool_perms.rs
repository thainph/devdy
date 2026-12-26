//! The desktop's standing tool permissions ("allow always" / "deny always"),
//! reached from Remote Control.
//!
//! Those choices live in the desktop window's own storage (`stores/toolPermissions.ts`),
//! not in SQLite, so the Host asks the main window: it emits
//! [`TOOL_PERMS_REQUEST_EVENT`] with an operation, the window applies it through
//! the same store the project settings page uses (and syncs the live sessions),
//! then answers with [`remote_tool_perms_reply`]. No answer within
//! [`REPLY_TIMEOUT`] (window not loaded) is an error, never a guess.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

/// Host → main window: apply / read one project's tool permissions.
pub const TOOL_PERMS_REQUEST_EVENT: &str = "remote:tool_perms_request";
/// How long the main window has to answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
/// Longest tool name accepted (MCP tools are `mcp__<server>__<tool>`).
pub const MAX_TOOL_LEN: usize = 256;

/// One project's standing choices, tool names only.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ToolPerms {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

/// What the main window is asked to do (the project settings page's buttons).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ToolPermOp {
    Get,
    Allow { tool: String },
    Deny { tool: String },
    Reset { tool: String },
    ResetAll,
}

impl ToolPermOp {
    /// Parse the wire `{ op, tool }`; a tool name must be short and printable.
    pub fn parse(op: Option<&str>, tool: Option<&str>) -> Option<Self> {
        let tool = || {
            tool.map(str::trim)
                .filter(|t| {
                    !t.is_empty() && t.len() <= MAX_TOOL_LEN && t.chars().all(|c| !c.is_control())
                })
                .map(str::to_string)
        };
        match op? {
            "allow" => Some(ToolPermOp::Allow { tool: tool()? }),
            "deny" => Some(ToolPermOp::Deny { tool: tool()? }),
            "reset" => Some(ToolPermOp::Reset { tool: tool()? }),
            "reset_all" => Some(ToolPermOp::ResetAll),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize)]
struct Request<'a> {
    request_id: &'a str,
    project_id: &'a str,
    #[serde(flatten)]
    op: &'a ToolPermOp,
}

fn pending() -> &'static Mutex<HashMap<String, oneshot::Sender<ToolPerms>>> {
    static PENDING: OnceLock<Mutex<HashMap<String, oneshot::Sender<ToolPerms>>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Apply `op` to `project_id`'s tool permissions in the main window and return
/// the resulting lists.
pub async fn request(
    app: &AppHandle,
    project_id: &str,
    op: ToolPermOp,
) -> Result<ToolPerms, String> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    pending()
        .lock()
        .map_err(|e| e.to_string())?
        .insert(request_id.clone(), tx);
    let sent = app.emit_to(
        "main",
        TOOL_PERMS_REQUEST_EVENT,
        Request {
            request_id: &request_id,
            project_id,
            op: &op,
        },
    );
    let outcome = match sent {
        Ok(()) => match tokio::time::timeout(REPLY_TIMEOUT, rx).await {
            Ok(Ok(perms)) => Ok(perms),
            _ => Err("the desktop window did not answer".to_string()),
        },
        Err(e) => Err(e.to_string()),
    };
    if let Ok(mut map) = pending().lock() {
        map.remove(&request_id);
    }
    outcome
}

/// Main window → Host: the lists after a [`TOOL_PERMS_REQUEST_EVENT`].
#[tauri::command]
pub fn remote_tool_perms_reply(request_id: String, allow: Vec<String>, deny: Vec<String>) {
    let tx = pending()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&request_id));
    if let Some(tx) = tx {
        let _ = tx.send(ToolPerms { allow, deny });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_need_a_short_printable_tool() {
        assert_eq!(
            ToolPermOp::parse(Some("allow"), Some(" Bash ")),
            Some(ToolPermOp::Allow {
                tool: "Bash".into()
            })
        );
        assert_eq!(
            ToolPermOp::parse(Some("reset_all"), None),
            Some(ToolPermOp::ResetAll)
        );
        assert_eq!(ToolPermOp::parse(Some("deny"), None), None);
        assert_eq!(ToolPermOp::parse(Some("deny"), Some("")), None);
        assert_eq!(ToolPermOp::parse(Some("deny"), Some("a\nb")), None);
        assert_eq!(
            ToolPermOp::parse(Some("deny"), Some(&"x".repeat(MAX_TOOL_LEN + 1))),
            None
        );
        assert_eq!(
            ToolPermOp::parse(Some("get"), None),
            None,
            "a read is not a wire op"
        );
        assert_eq!(ToolPermOp::parse(None, Some("Bash")), None);
    }

    #[test]
    fn request_carries_the_op_flat() {
        let op = ToolPermOp::Reset {
            tool: "Bash".into(),
        };
        let v = serde_json::to_value(Request {
            request_id: "r",
            project_id: "p",
            op: &op,
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "request_id": "r", "project_id": "p", "op": "reset", "tool": "Bash" })
        );
    }

    #[test]
    fn a_reply_resolves_its_request_once() {
        let (tx, mut rx) = oneshot::channel();
        pending().lock().unwrap().insert("req-1".into(), tx);
        remote_tool_perms_reply("req-1".into(), vec!["Bash".into()], vec![]);
        remote_tool_perms_reply("req-1".into(), vec![], vec![]);
        assert_eq!(
            rx.try_recv().unwrap(),
            ToolPerms {
                allow: vec!["Bash".into()],
                deny: vec![]
            }
        );
    }
}
