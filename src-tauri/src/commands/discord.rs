//! Desktop-only Discord credential settings. No credential is returned to the UI.
use crate::{
    secrets,
    slack_threads::discord::api::{AppInfo, DiscordClient, DiscordError, DiscordHttp},
};
use serde::Serialize;
use std::sync::Arc;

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

#[tauri::command]
pub async fn get_discord_bot_status() -> Result<DiscordBotStatus, String> {
    let has_token = tokio::task::spawn_blocking(secrets::has_discord_bot_token)
        .await
        .map_err(|_| STORAGE_ERROR)?;
    Ok(DiscordBotStatus { has_token })
}
async fn validate_and_save(
    cfg: Arc<DiscordHttp>,
    token: String,
    save: impl FnOnce(String) -> Result<(), String> + Send + 'static,
) -> Result<DiscordBotInfo, String> {
    let token = normalize(&token)?;
    let info = DiscordClient::new(cfg, token.clone())
        .application()
        .await
        .map_err(error)?;
    tokio::task::spawn_blocking(move || save(token))
        .await
        .map_err(|_| STORAGE_ERROR)??;
    Ok(info.into())
}
#[tauri::command]
pub async fn set_discord_bot_token(token: String) -> Result<DiscordBotInfo, String> {
    validate_and_save(Arc::new(DiscordHttp::default()), token, |token| {
        secrets::set_discord_bot_token(&token).map_err(|_| STORAGE_ERROR.to_owned())
    })
    .await
}
#[tauri::command]
pub async fn delete_discord_bot_token() -> Result<(), String> {
    tokio::task::spawn_blocking(secrets::delete_discord_bot_token)
        .await
        .map_err(|_| STORAGE_ERROR)?
        .map_err(|_| STORAGE_ERROR.to_owned())
}
#[tauri::command]
pub async fn test_discord_bot() -> Result<DiscordBotInfo, String> {
    let token = tokio::task::spawn_blocking(secrets::get_discord_bot_token)
        .await
        .map_err(|_| STORAGE_ERROR)?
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
            let result = validate_and_save(cfg, format!(" Bot {TOKEN} "), move |token| {
                *saved.lock().unwrap() = token;
                Ok(())
            })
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
