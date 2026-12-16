//! Desktop-only Slack accounts (Settings → Slack) and translating one thread
//! on demand. A token only comes in; no command returns one. Errors are
//! `"<code>: <detail>"` strings.

use crate::slack_threads::accounts::SlackAccount;
use crate::slack_threads::SlackThreadsState;
use tauri::State;

const TODO: &str = "slack_error: not available yet";

#[tauri::command]
pub async fn list_slack_accounts(
    _state: State<'_, SlackThreadsState>,
) -> Result<Vec<SlackAccount>, String> {
    Err(TODO.into())
}

/// Verify `token` and save it; a workspace already there gets the new token.
#[tauri::command]
pub async fn add_slack_account(
    _state: State<'_, SlackThreadsState>,
    token: String,
) -> Result<SlackAccount, String> {
    drop(token);
    Err(TODO.into())
}

#[tauri::command]
pub async fn test_slack_account(
    _state: State<'_, SlackThreadsState>,
    id: String,
) -> Result<SlackAccount, String> {
    drop(id);
    Err(TODO.into())
}

#[tauri::command]
pub async fn delete_slack_account(
    _state: State<'_, SlackThreadsState>,
    id: String,
) -> Result<(), String> {
    drop(id);
    Err(TODO.into())
}

/// Translate a thread's untranslated messages, whatever the auto-translate
/// setting says.
#[tauri::command]
pub async fn translate_slack_thread(
    _state: State<'_, SlackThreadsState>,
    id: String,
) -> Result<(), String> {
    drop(id);
    Err(TODO.into())
}
