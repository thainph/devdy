//! Desktop-only Discord credential settings. No credential is returned to the UI.
use crate::{
    secrets,
    slack_threads::discord::api::{AppInfo, DiscordClient, DiscordError, DiscordHttp},
};
use serde::Serialize;
use std::sync::{Arc, LazyLock};
use tokio::sync::Mutex;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordBotStatus {
    has_token: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordBotInfo {
    app_id: String,
    bot_name: String,
    owner_name: Option<String>,
    content_intent: bool,
    invite_url: String,
}
impl From<AppInfo> for DiscordBotInfo {
    fn from(app: AppInfo) -> Self {
        Self { invite_url: format!("https://discord.com/oauth2/authorize?client_id={}&scope=bot&permissions=274877973504", app.app_id),
            app_id: app.app_id, bot_name: app.bot_name, owner_name: app.owner_name, content_intent: app.content_intent }
    }
}
fn error(e: DiscordError) -> String {
    let code = match e {
        DiscordError::Unauthorized => "invalid_auth",
        DiscordError::Forbidden { .. } => "missing_access",
        DiscordError::RateLimited => "rate_limited",
        DiscordError::Network(_) => "network",
        _ => "discord_error",
    };
    format!("{code}: {e}")
}
fn normalize(token: &str) -> Result<String, String> {
    let trimmed = token.trim();
    let token = if trimmed == "Bot" {
        ""
    } else {
        trimmed.strip_prefix("Bot ").unwrap_or(trimmed)
    };
    if token.is_empty() || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("invalid_auth: invalid bot token format".into());
    }
    Ok(token.to_owned())
}
const STORAGE_ERROR: &str = "discord_error: credential storage unavailable";

/// Generation allocation and guarded writes share one lock. Never hold it during HTTP.
#[derive(Default)]
struct TokenOperations(Mutex<u64>);
impl TokenOperations {
    async fn begin(&self) -> Result<u64, String> {
        let mut generation = self.0.lock().await;
        *generation = generation.checked_add(1).ok_or(STORAGE_ERROR)?;
        Ok(*generation)
    }
    fn commit<T>(
        &self,
        generation: u64,
        write: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        // Called only from spawn_blocking; Keychain may wait for user permission.
        let current = self.0.blocking_lock();
        if *current != generation {
            return Err("superseded: a newer token operation replaced this request".into());
        }
        write()
    }
}
static TOKEN_OPERATIONS: LazyLock<Arc<TokenOperations>> = LazyLock::new(|| Arc::default());
fn storage_result<T>(result: anyhow::Result<T>) -> Result<T, String> {
    result.map_err(|_| STORAGE_ERROR.to_owned())
}
#[tauri::command]
pub async fn get_discord_bot_status() -> Result<DiscordBotStatus, String> {
    let has_token = storage_result(
        tokio::task::spawn_blocking(secrets::has_discord_bot_token)
            .await
            .map_err(|_| STORAGE_ERROR)?,
    )?;
    Ok(DiscordBotStatus { has_token })
}
async fn validate_and_save(
    operations: Arc<TokenOperations>,
    cfg: Arc<DiscordHttp>,
    token: String,
    save: impl FnOnce(String) -> Result<(), String> + Send + 'static,
) -> Result<DiscordBotInfo, String> {
    let generation = operations.begin().await?;
    let token = normalize(&token)?;
    let info = DiscordClient::new(cfg, token.clone())
        .application()
        .await
        .map_err(error)?;
    tokio::task::spawn_blocking(move || operations.commit(generation, || save(token)))
        .await
        .map_err(|_| STORAGE_ERROR)??;
    Ok(info.into())
}
async fn delete_token(
    operations: Arc<TokenOperations>,
    delete: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let generation = operations.begin().await?;
    tokio::task::spawn_blocking(move || operations.commit(generation, delete))
        .await
        .map_err(|_| STORAGE_ERROR)?
}
#[tauri::command]
pub async fn set_discord_bot_token(token: String) -> Result<DiscordBotInfo, String> {
    validate_and_save(
        TOKEN_OPERATIONS.clone(),
        Arc::new(DiscordHttp::default()),
        token,
        |token| storage_result(secrets::set_discord_bot_token(&token)),
    )
    .await
}
#[tauri::command]
pub async fn delete_discord_bot_token() -> Result<(), String> {
    delete_token(TOKEN_OPERATIONS.clone(), || {
        storage_result(secrets::delete_discord_bot_token())
    })
    .await
}
#[tauri::command]
pub async fn test_discord_bot() -> Result<DiscordBotInfo, String> {
    let token = storage_result(
        tokio::task::spawn_blocking(secrets::get_discord_bot_token)
            .await
            .map_err(|_| STORAGE_ERROR)?,
    )?
    .ok_or("no_token: no Discord bot token configured")?;
    DiscordClient::new(Arc::new(DiscordHttp::default()), token)
        .application()
        .await
        .map(Into::into)
        .map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slack_threads::discord::api::tests::{server, Mock, TOKEN};
    use serde_json::json;
    use std::sync::Mutex;
    #[tokio::test(flavor = "current_thread")]
    async fn blocked_keychain_write_keeps_runtime_responsive_and_later_delete_wins() {
        use std::{sync::mpsc, time::Duration};
        let operations = Arc::<TokenOperations>::default();
        let saved = Arc::new(Mutex::new(Some("old".to_owned())));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (progress_tx, progress_rx) = mpsc::channel();
        // Always release the blocked write, even if a regression blocks the only
        // async thread. The boolean makes that regression fail without hanging.
        let watchdog = std::thread::spawn(move || {
            let progressed = progress_rx.recv_timeout(Duration::from_secs(3)).is_ok();
            release_tx.send(()).unwrap();
            progressed
        });
        let (cfg, server_task) = server(Mock::new(200, json!({"id":"1", "flags":0}))).await;
        let save_operations = operations.clone();
        let save_state = saved.clone();
        let save = tokio::spawn(async move {
            validate_and_save(save_operations, cfg, "token-A".into(), move |token| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                *save_state.lock().unwrap() = Some(token);
                Ok(())
            })
            .await
        });
        entered_rx.await.unwrap();
        let delete_started = Arc::new(tokio::sync::Notify::new());
        let started = delete_started.clone();
        let delete_state = saved.clone();
        let delete = tokio::spawn(async move {
            started.notify_one();
            delete_token(operations, move || {
                *delete_state.lock().unwrap() = None;
                Ok(())
            })
            .await
        });
        // On current_thread, this resumes only after delete has been polled and
        // yielded while waiting for the write's lock.
        delete_started.notified().await;
        tokio::spawn(async move {
            progress_tx.send(()).unwrap();
        })
        .await
        .unwrap();
        assert!(save.await.unwrap().is_ok());
        delete.await.unwrap().unwrap();
        assert!(
            watchdog.join().unwrap(),
            "async work stalled behind the Keychain write"
        );
        assert_eq!(*saved.lock().unwrap(), None);
        server_task.abort();
    }
    #[test]
    fn storage_errors_are_sanitized() {
        let status: Result<bool, String> =
            storage_result(Err(anyhow::anyhow!("private Keychain detail")));
        let token: Result<Option<String>, String> =
            storage_result(Err(anyhow::anyhow!("private Keychain detail")));
        assert_eq!(status.unwrap_err(), STORAGE_ERROR);
        assert_eq!(token.unwrap_err(), STORAGE_ERROR);
    }
    #[tokio::test]
    async fn slow_validation_cannot_overwrite_delete_or_newer_save() {
        for delete in [true, false] {
            let operations = Arc::<TokenOperations>::default();
            let saved = Arc::new(Mutex::new(Some("old".to_owned())));
            let started = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let mut mock = Mock::new(200, json!({"id":"1", "flags":0}));
            mock.request_started = Some(started.clone());
            mock.response_release = Some(release.clone());
            let (cfg, slow_server) = server(mock).await;
            let slow_operations = operations.clone();
            let slow_saved = saved.clone();
            let slow = tokio::spawn(async move {
                validate_and_save(slow_operations, cfg, "token-A".into(), move |token| {
                    *slow_saved.lock().unwrap() = Some(token);
                    Ok(())
                })
                .await
            });
            started.notified().await;
            let latest_saved = saved.clone();
            if delete {
                delete_token(operations, move || {
                    *latest_saved.lock().unwrap() = None;
                    Ok(())
                })
                .await
                .unwrap();
            } else {
                let (cfg, fast_server) = server(Mock::new(200, json!({"id":"1", "flags":0}))).await;
                assert!(
                    validate_and_save(operations, cfg, "token-B".into(), move |token| {
                        *latest_saved.lock().unwrap() = Some(token);
                        Ok(())
                    })
                    .await
                    .is_ok()
                );
                fast_server.abort();
            }
            // Release A's application response, then its user response.
            release.notify_one();
            started.notified().await;
            release.notify_one();
            let error = slow.await.unwrap().err().expect("stale save must fail");
            assert!(error.starts_with("superseded:"));
            assert_eq!(
                *saved.lock().unwrap(),
                if delete {
                    None
                } else {
                    Some("token-B".to_owned())
                }
            );
            slow_server.abort();
        }
    }
    #[test]
    fn discord_settings_are_desktop_only() {
        for command in [
            "get_discord_bot_status",
            "set_discord_bot_token",
            "delete_discord_bot_token",
            "test_discord_bot",
        ] {
            assert!(!crate::remote::command::ALLOW_LIST.contains(&command));
        }
    }
    #[test]
    fn token_format_and_error_codes() {
        assert_eq!(normalize("  Bot abc.def  ").unwrap(), "abc.def");
        for token in ["", "Bot ", "a b", "a\nb", "a\u{0000}b"] {
            assert!(normalize(token).is_err());
        }
        assert!(error(DiscordError::Unauthorized).starts_with("invalid_auth:"));
        assert!(error(DiscordError::Forbidden { code: 50001 }).starts_with("missing_access:"));
        assert!(error(DiscordError::RateLimited).starts_with("rate_limited:"));
        assert!(error(DiscordError::Network("request failed".into())).starts_with("network:"));
    }
    #[tokio::test]
    async fn validates_before_saving_and_keeps_old_token_on_failure() {
        let old = Arc::new(std::sync::Mutex::new("old-token".to_owned()));
        for status in [401, 403, 200] {
            let (cfg, task) = server(Mock::new(status, json!({"id":"1", "flags":1<<19}))).await;
            let saved = old.clone();
            let result = validate_and_save(
                Arc::default(),
                cfg,
                format!(" Bot {TOKEN} "),
                move |token| {
                    *saved.lock().unwrap() = token;
                    Ok(())
                },
            )
            .await;
            if status == 200 {
                let info = result.unwrap();
                assert_eq!(*old.lock().unwrap(), TOKEN);
                assert!(info
                    .invite_url
                    .contains("client_id=1&scope=bot&permissions=274877973504"));
            } else {
                assert!(result.is_err());
                assert_eq!(*old.lock().unwrap(), "old-token");
            }
            task.abort();
        }
    }
}
