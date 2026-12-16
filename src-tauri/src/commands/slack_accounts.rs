//! Desktop-only Slack accounts (Settings → Slack) and translating one thread
//! on demand. A token only comes in; no command returns one. Errors are
//! `"<code>: <detail>"` strings.

use crate::slack_threads::accounts::SlackAccount;
use crate::slack_threads::SlackThreadsState;
use tauri::State;

type CmdResult<T> = Result<T, String>;

#[tauri::command]
pub async fn list_slack_accounts(
    state: State<'_, SlackThreadsState>,
) -> CmdResult<Vec<SlackAccount>> {
    Ok(state.ctx().list_accounts().await?)
}

/// Verify `token` and save it; a workspace already there gets the new token.
#[tauri::command]
pub async fn add_slack_account(
    state: State<'_, SlackThreadsState>,
    token: String,
) -> CmdResult<SlackAccount> {
    Ok(state.ctx().add_account(&token).await?)
}

/// Check an account again. The answer may have another id: two accounts of one
/// workspace are merged.
#[tauri::command]
pub async fn test_slack_account(
    state: State<'_, SlackThreadsState>,
    id: String,
) -> CmdResult<SlackAccount> {
    Ok(state.ctx().test_account(&id).await?)
}

#[tauri::command]
pub async fn delete_slack_account(
    state: State<'_, SlackThreadsState>,
    id: String,
) -> CmdResult<()> {
    Ok(state.ctx().delete_account(&id).await?)
}

/// Translate a thread's untranslated messages, whatever the auto-translate
/// setting says.
#[tauri::command]
pub async fn translate_slack_thread(
    state: State<'_, SlackThreadsState>,
    id: String,
) -> CmdResult<()> {
    let _sync = crate::sync_freeze::shared().await?;
    Ok(state.translate(&id).await?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn slack_accounts_are_desktop_only() {
        for command in [
            "list_slack_accounts",
            "add_slack_account",
            "test_slack_account",
            "delete_slack_account",
        ] {
            assert!(!crate::remote::command::ALLOW_LIST.contains(&command));
        }
    }
}
