//! Read-only Discord REST client. Credentials never enter URLs or diagnostics.
use reqwest::{
    header::{HeaderValue, AUTHORIZATION, RETRY_AFTER},
    Url,
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub struct DiscordHttp {
    pub api_base: String,
    pub trusted_test_origin: Option<String>,
    pub wait_unit: Duration,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub download_idle_timeout: Duration,
    pub download_max_duration: Duration,
}
impl Default for DiscordHttp {
    fn default() -> Self {
        Self {
            api_base: "https://discord.com/api/v10/".into(),
            trusted_test_origin: None,
            wait_unit: Duration::from_secs(1),
            timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(15),
            download_idle_timeout: Duration::from_secs(30),
            download_max_duration: Duration::from_secs(30 * 60),
        }
    }
}
fn clean_url(u: &Url) -> bool {
    u.username().is_empty() && u.password().is_none() && u.fragment().is_none()
}
impl DiscordHttp {
    fn test_allowed(&self, u: &Url) -> bool {
        self.trusted_test_origin.as_ref().is_some_and(|o| {
            matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
                && u.origin().ascii_serialization() == *o
        })
    }
    fn token_allowed(&self, u: &Url) -> bool {
        clean_url(u)
            && (self.test_allowed(u)
                || (u.scheme() == "https"
                    && u.host_str() == Some("discord.com")
                    && u.port_or_known_default() == Some(443)
                    && u.path().starts_with("/api/v10/")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordError {
    Unauthorized,
    Forbidden { code: i64 },
    NotFound { code: i64 },
    RateLimited,
    Network(String),
    Http { status: u16, code: i64 },
}
impl std::fmt::Display for DiscordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized => f.write_str("unauthorized"),
            Self::Forbidden { code } => write!(f, "forbidden (Discord code {code})"),
            Self::NotFound { code } => write!(f, "not found (Discord code {code})"),
            Self::RateLimited => f.write_str("rate limited"),
            Self::Http {
                status: 413,
                code: 0,
            } => f.write_str("Discord response exceeds size limit"),
            Self::Http { status: 0, .. } => f.write_str("invalid Discord ID or response structure"),
            Self::Network(e) => f.write_str(e),
            Self::Http { status, code } => write!(f, "HTTP {status} (Discord code {code})"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppInfo {
    pub app_id: String,
    // Identity fields are consumed by the next fetch integration step.
    #[allow(dead_code)]
    pub bot_user_id: String,
    pub bot_name: String,
    #[allow(dead_code)]
    pub owner_id: Option<String>,
    pub owner_name: Option<String>,
    #[allow(dead_code)]
    pub owner_avatar_url: Option<String>,
    pub content_intent: bool,
}
#[derive(Clone)]
pub struct DiscordClient {
    cfg: Arc<DiscordHttp>,
    http: reqwest::Client,
    token: String,
}
impl std::fmt::Debug for DiscordClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordClient").finish_non_exhaustive()
    }
}
fn malformed() -> DiscordError {
    DiscordError::Http { status: 0, code: 0 }
}
fn id(value: &str) -> Result<&str, DiscordError> {
    if !value.is_empty()
        && value.bytes().all(|c| c.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|n| n > 0)
    {
        Ok(value)
    } else {
        Err(malformed())
    }
}
fn string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}
const SUCCESS_BODY_LIMIT: usize = 16 * 1024 * 1024;
const ERROR_BODY_LIMIT: usize = 64 * 1024;

async fn bounded_body(mut response: reqwest::Response) -> Result<Vec<u8>, DiscordError> {
    let limit = if response.status().is_success() {
        SUCCESS_BODY_LIMIT
    } else {
        ERROR_BODY_LIMIT
    };
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| DiscordError::Network("response read failed".into()))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(DiscordError::Http {
                status: 413,
                code: 0,
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
fn object_id(value: &Value) -> Result<&str, DiscordError> {
    if !value.is_object() {
        return Err(malformed());
    }
    id(value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(malformed)?)
}
fn object(value: Value, expected: &str) -> Result<Value, DiscordError> {
    if object_id(&value)? != expected {
        return Err(malformed());
    }
    Ok(value)
}
fn list(value: Value) -> Result<Vec<Value>, DiscordError> {
    let entries = value.as_array().ok_or_else(malformed)?;
    for entry in entries {
        object_id(entry)?;
    }
    Ok(entries.clone())
}
fn app_flags(app: &Value) -> Result<u64, DiscordError> {
    object_id(app)?;
    app.get("flags")
        .and_then(Value::as_u64)
        .ok_or_else(malformed)
}
fn retry_seconds(header: Option<&str>, body: &Value) -> f64 {
    let valid = |n: &f64| n.is_finite() && *n >= 0.0;
    header
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(valid)
        .or_else(|| {
            body.get("retry_after")
                .and_then(Value::as_f64)
                .filter(valid)
        })
        .unwrap_or(5.0)
}
impl DiscordClient {
    pub fn new(cfg: Arc<DiscordHttp>, token: String) -> Self {
        // No redirects: even a same-host redirect can leave the API path.
        let http = reqwest::Client::builder()
            .connect_timeout(cfg.connect_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("HTTP client configuration");
        Self { cfg, http, token }
    }
    async fn get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value, DiscordError> {
        let mut url = Url::parse(&self.cfg.api_base)
            .and_then(|u| u.join(path))
            .map_err(|_| malformed())?;
        if !self.cfg.token_allowed(&url) {
            return Err(malformed());
        }
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params.iter().copied());
        }
        let mut auth = HeaderValue::from_str(&format!("Bot {}", self.token))
            .map_err(|_| DiscordError::Unauthorized)?;
        auth.set_sensitive(true);
        let mut rate = 0;
        let mut net = 0;
        loop {
            let response = self
                .http
                .get(url.clone())
                .timeout(self.cfg.timeout)
                .header(AUTHORIZATION, auth.clone())
                .header(
                    reqwest::header::USER_AGENT,
                    concat!(
                        "DiscordBot (https://github.com/thainph/devdy, ",
                        env!("CARGO_PKG_VERSION"),
                        ")"
                    ),
                )
                .send()
                .await;
            let r = match response {
                Ok(r) => r,
                Err(_) if net < 2 => {
                    tokio::time::sleep(self.cfg.wait_unit * [1, 3][net]).await;
                    net += 1;
                    continue;
                }
                Err(_) => return Err(DiscordError::Network("request failed".into())),
            };
            let status = r.status().as_u16();
            let retry = r
                .headers()
                .get(RETRY_AFTER)
                .and_then(|h| h.to_str().ok())
                .map(str::to_owned);
            let bytes = match bounded_body(r).await {
                Err(DiscordError::Network(_)) if net < 2 && status != 401 && status != 403 => {
                    tokio::time::sleep(self.cfg.wait_unit * [1, 3][net]).await;
                    net += 1;
                    continue;
                }
                result => result?,
            };
            let body = match serde_json::from_slice::<Value>(&bytes) {
                Ok(body) => body,
                Err(_) if (200..300).contains(&status) => return Err(malformed()),
                Err(_) => Value::Null,
            };
            let code = body.get("code").and_then(Value::as_i64).unwrap_or(0);
            match status {
                401 => return Err(DiscordError::Unauthorized),
                403 => return Err(DiscordError::Forbidden { code }),
                404 => return Err(DiscordError::NotFound { code }),
                429 if rate < 3 => {
                    let seconds = retry_seconds(retry.as_deref(), &body);
                    if seconds > 60.0 {
                        return Err(DiscordError::RateLimited);
                    }
                    rate += 1;
                    let wait = self
                        .cfg
                        .wait_unit
                        .mul_f64(seconds)
                        .min(Duration::from_secs(60));
                    tokio::time::sleep(wait).await;
                }
                429 => return Err(DiscordError::RateLimited),
                500..=599 if net < 2 => {
                    tokio::time::sleep(self.cfg.wait_unit * [1, 3][net]).await;
                    net += 1;
                }
                500..=599 => {
                    return Err(DiscordError::Network(format!(
                        "HTTP {status} (Discord code {code})"
                    )))
                }
                200..=299 => return Ok(body),
                _ => return Err(DiscordError::Http { status, code }),
            }
        }
    }
    pub async fn application(&self) -> Result<AppInfo, DiscordError> {
        let app = self.get("applications/@me", &[]).await?;
        let flags = app_flags(&app)?;
        let bot = self.get("users/@me", &[]).await?;
        object_id(&bot)?;
        let app_id = string(&app, "id").ok_or_else(malformed)?;
        let bot_user_id = string(&bot, "id").ok_or_else(malformed)?;
        id(&app_id)?;
        id(&bot_user_id)?;
        let (owner_id, owner) = if let Some(team) = app.get("team").filter(|t| !t.is_null()) {
            let owner_id = string(team, "owner_user_id").filter(|s| id(s).is_ok());
            let owner = team
                .get("members")
                .and_then(Value::as_array)
                .and_then(|members| {
                    members
                        .iter()
                        .filter_map(|m| m.get("user"))
                        .find(|u| string(u, "id") == owner_id)
                });
            (owner_id, owner)
        } else {
            (
                app.get("owner")
                    .and_then(|o| string(o, "id"))
                    .filter(|s| id(s).is_ok()),
                app.get("owner"),
            )
        };
        let avatar = owner
            .and_then(|o| string(o, "avatar"))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
        let owner_avatar_url = owner_id
            .as_deref()
            .filter(|s| id(s).is_ok())
            .zip(avatar)
            .map(|(id, hash)| format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png"));
        Ok(AppInfo {
            app_id,
            bot_user_id,
            bot_name: string(&bot, "username").unwrap_or_default(),
            owner_name: owner
                .and_then(|o| string(o, "global_name").or_else(|| string(o, "username"))),
            owner_id,
            owner_avatar_url,
            content_intent: flags & ((1 << 18) | (1 << 19)) != 0,
        })
    }
    // Rechecked before persisting fetched messages, without a second user lookup.
    #[allow(dead_code)]
    pub async fn content_intent(&self) -> Result<bool, DiscordError> {
        Ok(app_flags(&self.get("applications/@me", &[]).await?)? & ((1 << 18) | (1 << 19)) != 0)
    }
    // Read endpoints are wired by the next fetch integration step.
    #[allow(dead_code)]
    pub async fn channel(&self, channel: &str) -> Result<Value, DiscordError> {
        object(
            self.get(&format!("channels/{}", id(channel)?), &[]).await?,
            channel,
        )
    }
    #[allow(dead_code)]
    pub async fn message(&self, channel: &str, message: &str) -> Result<Value, DiscordError> {
        object(
            self.get(
                &format!("channels/{}/messages/{}", id(channel)?, id(message)?),
                &[],
            )
            .await?,
            message,
        )
    }
    #[allow(dead_code)]
    pub async fn messages_before(
        &self,
        channel: &str,
        before: Option<&str>,
    ) -> Result<Vec<Value>, DiscordError> {
        let mut params = vec![("limit", "100")];
        let mut previous = match before {
            Some(before) => {
                params.push(("before", id(before)?));
                Some(before.parse::<u64>().map_err(|_| malformed())?)
            }
            None => None,
        };
        let messages = list(
            self.get(&format!("channels/{}/messages", id(channel)?), &params)
                .await?,
        )?;
        for message in &messages {
            let current = object_id(message)?
                .parse::<u64>()
                .map_err(|_| malformed())?;
            if previous.is_some_and(|previous| current >= previous) {
                return Err(malformed());
            }
            previous = Some(current);
        }
        Ok(messages)
    }
    #[allow(dead_code)]
    pub async fn guild(&self, guild: &str) -> Result<Value, DiscordError> {
        object(
            self.get(&format!("guilds/{}", id(guild)?), &[]).await?,
            guild,
        )
    }
    #[allow(dead_code)]
    pub async fn guild_channels(&self, guild: &str) -> Result<Vec<Value>, DiscordError> {
        list(
            self.get(&format!("guilds/{}/channels", id(guild)?), &[])
                .await?,
        )
    }
    #[allow(dead_code)]
    pub async fn guild_roles(&self, guild: &str) -> Result<Vec<Value>, DiscordError> {
        list(
            self.get(&format!("guilds/{}/roles", id(guild)?), &[])
                .await?,
        )
    }
}

// CDN downloads are wired by the next fetch integration step.
#[allow(dead_code)]
pub fn cdn_allowed(cfg: &DiscordHttp, url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        clean_url(&u)
            && (cfg.test_allowed(&u)
                || (u.scheme() == "https"
                    && u.port_or_known_default() == Some(443)
                    && matches!(
                        u.host_str(),
                        Some("cdn.discordapp.com" | "media.discordapp.net")
                    )))
    })
}
/// Redirects enforce the same host boundary as `cdn_get`.
#[allow(dead_code)]
pub fn cdn_client(cfg: &DiscordHttp) -> reqwest::Client {
    let policy_cfg = cfg.clone();
    reqwest::Client::builder()
        .connect_timeout(cfg.connect_timeout)
        .read_timeout(cfg.download_idle_timeout)
        .timeout(cfg.download_max_duration)
        .redirect(reqwest::redirect::Policy::custom(move |a| {
            if a.previous().len() >= 5 || !cdn_allowed(&policy_cfg, a.url().as_str()) {
                a.stop()
            } else {
                a.follow()
            }
        }))
        .build()
        .expect("CDN client configuration")
}

/// Token-free CDN GET with validation of the initial URL and sanitized errors.
#[allow(dead_code)]
pub async fn cdn_get(
    cfg: &DiscordHttp,
    client: &reqwest::Client,
    url: &str,
) -> Result<reqwest::Response, DiscordError> {
    if !cdn_allowed(cfg, url) {
        return Err(malformed());
    }
    client
        .get(url)
        .send()
        .await
        .map_err(|_| DiscordError::Network("CDN request failed".into()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode, Uri},
        response::{IntoResponse, Response},
        routing::get,
        Json, Router,
    };
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };
    pub(crate) const TOKEN: &str = "fake-discord-secret";
    #[derive(Clone)]
    pub(crate) struct Mock {
        pub status: u16,
        pub body: Value,
        pub calls: Arc<AtomicUsize>,
        pub requests: Arc<Mutex<Vec<(String, HeaderMap)>>>,
        pub location: Option<String>,
        pub retry_header: Option<String>,
        pub recover_after: Option<usize>,
        pub chunked_bytes: Option<usize>,
        pub request_started: Option<Arc<tokio::sync::Notify>>,
        pub response_release: Option<Arc<tokio::sync::Notify>>,
    }
    impl Mock {
        pub(crate) fn new(status: u16, body: Value) -> Self {
            Self {
                status,
                body,
                calls: Arc::new(AtomicUsize::new(0)),
                requests: Arc::default(),
                location: None,
                retry_header: None,
                recover_after: None,
                chunked_bytes: None,
                request_started: None,
                response_release: None,
            }
        }
    }
    async fn handle(State(mock): State<Mock>, uri: Uri, headers: HeaderMap) -> Response {
        let count = mock.calls.fetch_add(1, Ordering::SeqCst);
        let status = if mock.recover_after.is_some_and(|n| count >= n) {
            200
        } else {
            mock.status
        };
        mock.requests
            .lock()
            .unwrap()
            .push((uri.to_string(), headers));
        if let Some(started) = &mock.request_started {
            started.notify_one();
        }
        if let Some(release) = &mock.response_release {
            release.notified().await;
        }
        if let Some(bytes) = mock.chunked_bytes {
            // Unknown stream length forces HTTP chunked framing, without Content-Length.
            let chunks = futures_util::stream::iter((0..bytes.div_ceil(8192)).map(move |index| {
                Ok::<_, std::io::Error>(vec![b' '; (bytes - index * 8192).min(8192)])
            }));
            return Response::builder()
                .status(status)
                .body(axum::body::Body::from_stream(chunks))
                .unwrap();
        }
        let body = if mock.status == 200 && uri.path() == "/api/v10/users/@me" {
            json!({"id":"2", "username":"Test bot"})
        } else {
            mock.body.clone()
        };
        let mut r = (StatusCode::from_u16(status).unwrap(), Json(body)).into_response();
        if let Some(header) = mock.retry_header {
            r.headers_mut()
                .insert("retry-after", header.parse().unwrap());
        }
        if let Some(location) = mock.location {
            r.headers_mut()
                .insert("location", location.parse().unwrap());
        }
        r
    }
    pub(crate) async fn server(mock: Mock) -> (Arc<DiscordHttp>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(get(handle)).with_state(mock);
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (
            Arc::new(DiscordHttp {
                api_base: format!("{origin}/api/v10/"),
                trusted_test_origin: Some(origin),
                wait_unit: Duration::from_millis(1),
                ..Default::default()
            }),
            task,
        )
    }
    #[tokio::test]
    async fn chunked_responses_have_hard_byte_limits_without_retries() {
        for (status, limit) in [
            (200, SUCCESS_BODY_LIMIT),
            (400, ERROR_BODY_LIMIT),
            (429, ERROR_BODY_LIMIT),
            (503, ERROR_BODY_LIMIT),
        ] {
            let mut mock = Mock::new(status, json!({}));
            mock.chunked_bytes = Some(limit + 1);
            let (cfg, task) = server(mock.clone()).await;
            let response = reqwest::get(&cfg.api_base).await.unwrap();
            assert!(response.headers().get("content-length").is_none());
            assert_eq!(response.headers()["transfer-encoding"], "chunked");
            drop(response);
            let before = mock.calls.load(Ordering::SeqCst);
            assert_eq!(
                DiscordClient::new(cfg, TOKEN.into())
                    .channel("1")
                    .await
                    .unwrap_err(),
                DiscordError::Http {
                    status: 413,
                    code: 0
                }
            );
            assert_eq!(mock.calls.load(Ordering::SeqCst), before + 1);
            task.abort();
        }
    }
    #[tokio::test]
    async fn oversized_retry_after_stops_and_invalid_headers_fall_back() {
        for (header, seconds) in [(Some("60.1"), 0.01), (None, 61.0)] {
            let mut mock = Mock::new(429, json!({"retry_after":seconds}));
            mock.retry_header = header.map(str::to_owned);
            let (cfg, task) = server(mock.clone()).await;
            assert_eq!(
                DiscordClient::new(cfg, TOKEN.into())
                    .channel("1")
                    .await
                    .unwrap_err(),
                DiscordError::RateLimited
            );
            assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
            task.abort();
        }
        for invalid in ["-1", "NaN", "wrong", "inf"] {
            assert_eq!(
                retry_seconds(Some(invalid), &json!({"retry_after":0.125})),
                0.125
            );
        }
    }
    #[tokio::test]
    async fn response_shapes_and_pagination_are_validated() {
        for value in [
            json!(null),
            json!([]),
            json!({}),
            json!({"id":1}),
            json!({"id":"2"}),
            json!({"id":"abc"}),
            json!({"id":"18446744073709551616"}),
        ] {
            let mock = Mock::new(200, value);
            let (cfg, task) = server(mock.clone()).await;
            let client = DiscordClient::new(cfg, TOKEN.into());
            for result in [
                client.channel("1").await,
                client.message("2", "1").await,
                client.guild("1").await,
            ] {
                let e = result.unwrap_err();
                assert!(matches!(e, DiscordError::Http { .. }));
                assert!(e.to_string().contains("invalid Discord"));
            }
            assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
            task.abort();
        }
        for value in [
            json!({"id":"1"}),
            json!([null]),
            json!([{}]),
            json!([{"id":"bad"}]),
        ] {
            let (cfg, task) = server(Mock::new(200, value)).await;
            let client = DiscordClient::new(cfg, TOKEN.into());
            assert!(matches!(
                client.guild_channels("1").await,
                Err(DiscordError::Http { .. })
            ));
            assert!(matches!(
                client.guild_roles("1").await,
                Err(DiscordError::Http { .. })
            ));
            task.abort();
        }
        for ids in [vec!["5", "6"], vec!["5", "5"], vec!["10"], vec!["11"]] {
            let body = Value::Array(ids.into_iter().map(|id| json!({"id":id})).collect());
            let (cfg, task) = server(Mock::new(200, body)).await;
            assert!(matches!(
                DiscordClient::new(cfg, TOKEN.into())
                    .messages_before("1", Some("10"))
                    .await,
                Err(DiscordError::Http { .. })
            ));
            task.abort();
        }
        let (cfg, task) = server(Mock::new(200, json!([{"id":"9"},{"id":"7"}]))).await;
        let client = DiscordClient::new(cfg, TOKEN.into());
        assert_eq!(
            client.messages_before("1", Some("10")).await.unwrap().len(),
            2
        );
        assert_eq!(client.messages_before("1", None).await.unwrap().len(), 2);
        task.abort();
    }
    #[tokio::test]
    async fn application_requires_flags_and_intent_check_only_fetches_application() {
        for body in [
            json!({"id":"1"}),
            json!({"id":"1", "flags":"0"}),
            json!({"flags":0}),
            json!({"id":"bad", "flags":0}),
        ] {
            let (cfg, task) = server(Mock::new(200, body)).await;
            let client = DiscordClient::new(cfg, TOKEN.into());
            assert!(matches!(
                client.application().await,
                Err(DiscordError::Http { .. })
            ));
            assert!(matches!(
                client.content_intent().await,
                Err(DiscordError::Http { .. })
            ));
            task.abort();
        }
        let mock = Mock::new(
            200,
            json!({"id":"1", "flags":1<<19, "owner":{"id":"bad", "username":"Owner"}}),
        );
        let (cfg, task) = server(mock.clone()).await;
        let client = DiscordClient::new(cfg, TOKEN.into());
        assert!(client.content_intent().await.unwrap());
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            mock.requests.lock().unwrap()[0].0,
            "/api/v10/applications/@me"
        );
        assert_eq!(client.application().await.unwrap().owner_id, None);
        task.abort();
    }
    #[tokio::test]
    async fn cdn_get_validates_initial_url_and_sanitizes_signed_urls() {
        let mock = Mock::new(200, json!({}));
        let (cfg, task) = server(mock.clone()).await;
        let client = cdn_client(&cfg);
        let disallowed = cfg.api_base.replace("127.0.0.1", "localhost");
        assert!(cdn_get(&cfg, &client, &disallowed).await.is_err());
        assert_eq!(mock.calls.load(Ordering::SeqCst), 0);
        task.abort();
        tokio::task::yield_now().await;
        let error = cdn_get(
            &cfg,
            &client,
            &format!("{}?signature=private-signature", cfg.api_base),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "CDN request failed");
        assert!(!format!("{error:?}").contains("private-signature"));
    }
    #[tokio::test]
    async fn api_headers_pagination_and_id_validation() {
        let mock = Mock::new(200, json!([{ "id":"5" }]));
        let (cfg, task) = server(mock.clone()).await;
        let client = DiscordClient::new(cfg, TOKEN.into());
        assert_eq!(
            client
                .messages_before("123", Some("456"))
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(client.channel("../users/@me").await.is_err());
        assert!(client.message("1", "2?token=x").await.is_err());
        assert!(client.messages_before("1", Some(" ")).await.is_err());
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        let records = mock.requests.lock().unwrap();
        assert_eq!(
            records[0].0,
            "/api/v10/channels/123/messages?limit=100&before=456"
        );
        assert_eq!(records[0].1[AUTHORIZATION], format!("Bot {TOKEN}"));
        assert_eq!(
            records[0].1[reqwest::header::USER_AGENT],
            concat!(
                "DiscordBot (https://github.com/thainph/devdy, ",
                env!("CARGO_PKG_VERSION"),
                ")"
            )
        );
        assert!(!format!("{client:?}").contains(TOKEN));
        task.abort();
    }
    #[tokio::test]
    async fn status_codes_retry_counts_and_redaction() {
        for (status, calls, expected) in [
            (401, 1, DiscordError::Unauthorized),
            (403, 1, DiscordError::Forbidden { code: 50001 }),
            (404, 1, DiscordError::NotFound { code: 50001 }),
            (429, 4, DiscordError::RateLimited),
            (
                503,
                3,
                DiscordError::Network("HTTP 503 (Discord code 50001)".into()),
            ),
        ] {
            let mock = Mock::new(
                status,
                json!({"code":50001, "message":TOKEN, "retry_after":0.001}),
            );
            let (cfg, task) = server(mock.clone()).await;
            let err = DiscordClient::new(cfg, TOKEN.into())
                .channel("1")
                .await
                .unwrap_err();
            assert_eq!(err, expected);
            assert!(!err.to_string().contains(TOKEN));
            assert!(!format!("{err:?}").contains(TOKEN));
            assert_eq!(mock.calls.load(Ordering::SeqCst), calls);
            task.abort();
        }
        assert_eq!(retry_seconds(Some("0.125"), &json!({})), 0.125);
        assert_eq!(retry_seconds(None, &json!({"retry_after":0.5})), 0.5);
        assert_eq!(retry_seconds(Some("900"), &json!({})), 900.0);
        assert_eq!(retry_seconds(Some("NaN"), &json!({})), 5.0);
    }
    #[tokio::test]
    async fn retries_can_recover_with_fractional_header_or_body() {
        for (status, header) in [(429, Some("0.025")), (429, None), (502, None)] {
            let mut mock = Mock::new(status, json!({"id":"1", "retry_after": 0.025}));
            mock.retry_header = header.map(str::to_owned);
            mock.recover_after = Some(1);
            let (cfg, task) = server(mock.clone()).await;
            assert!(DiscordClient::new(cfg, TOKEN.into())
                .channel("1")
                .await
                .is_ok());
            assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
            assert!(mock
                .requests
                .lock()
                .unwrap()
                .iter()
                .all(|(_, headers)| headers.contains_key(AUTHORIZATION)
                    && headers.contains_key("user-agent")));
            task.abort();
        }
    }
    #[tokio::test]
    async fn application_intents_team_owner_and_no_cache() {
        for flags in [0, 1 << 18, 1 << 19] {
            let mock = Mock::new(
                200,
                json!({"id":"1", "flags":flags, "owner":{"id":"99", "username":"Wrong"},
                "team":{"owner_user_id":"3", "members":[{"user":{"id":"4", "username":"Other"}},
                    {"user":{"id":"3", "username":"Owner", "avatar":"abc"}}]}}),
            );
            let (cfg, task) = server(mock.clone()).await;
            let client = DiscordClient::new(cfg, TOKEN.into());
            for _ in 0..2 {
                let info = client.application().await.unwrap();
                assert_eq!(info.content_intent, flags != 0);
                assert_eq!(info.bot_user_id, "2");
                assert_eq!(info.owner_id.as_deref(), Some("3"));
                assert_eq!(info.owner_name.as_deref(), Some("Owner"));
                assert_eq!(
                    info.owner_avatar_url.as_deref(),
                    Some("https://cdn.discordapp.com/avatars/3/abc.png")
                );
            }
            assert_eq!(mock.calls.load(Ordering::SeqCst), 4);
            task.abort();
        }
        let (cfg, task) = server(Mock::new(
            200,
            json!({"id":"1", "flags":0, "owner":{"id":"3", "username":"Solo"}}),
        ))
        .await;
        assert_eq!(
            DiscordClient::new(cfg, TOKEN.into())
                .application()
                .await
                .unwrap()
                .owner_name
                .as_deref(),
            Some("Solo")
        );
        task.abort();
    }
    #[tokio::test]
    async fn cdn_no_auth_and_redirects_do_not_escape() {
        let destination = Mock::new(200, json!({}));
        let (other, other_task) = server(destination.clone()).await;
        let mut redirect = Mock::new(302, json!({}));
        // Different host and port, outside either client's trusted origin.
        redirect.location = Some(other.api_base.replace("127.0.0.1", "localhost"));
        let (cfg, task) = server(redirect.clone()).await;
        assert!(DiscordClient::new(cfg.clone(), TOKEN.into())
            .channel("1")
            .await
            .is_err());
        let cdn = cdn_client(&cfg);
        assert_eq!(
            cdn_get(&cfg, &cdn, &cfg.api_base).await.unwrap().status(),
            302
        );
        assert_eq!(destination.calls.load(Ordering::SeqCst), 0);
        let records = redirect.requests.lock().unwrap();
        assert!(records[0].1.contains_key(AUTHORIZATION));
        assert!(!records[1].1.contains_key(AUTHORIZATION));
        task.abort();
        other_task.abort();
    }
    #[test]
    fn production_host_boundaries() {
        let cfg = DiscordHttp::default();
        for url in [
            "http://discord.com/api/v10/x",
            "https://discord.com.evil/api/v10/x",
            "https://discord.com/api/v9/x",
            "https://discord.com:444/api/v10/x",
            "https://a@discord.com/api/v10/x",
        ] {
            assert!(!cfg.token_allowed(&Url::parse(url).unwrap()));
        }
        assert!(cfg.token_allowed(&Url::parse("https://discord.com/api/v10/x").unwrap()));
        assert!(cdn_allowed(&cfg, "https://cdn.discordapp.com/a"));
        assert!(cdn_allowed(&cfg, "https://media.discordapp.net/a"));
        for url in [
            "http://cdn.discordapp.com/a",
            "https://cdn.discordapp.com.evil/a",
            "https://discord.com/a",
            "https://cdn.discordapp.com:444/a",
        ] {
            assert!(!cdn_allowed(&cfg, url));
        }
    }
    #[tokio::test]
    async fn network_errors_are_sanitized() {
        let (mut cfg, task) = server(Mock::new(200, json!({}))).await;
        task.abort();
        Arc::make_mut(&mut cfg).timeout = Duration::from_millis(20);
        tokio::task::yield_now().await;
        let e = DiscordClient::new(cfg, TOKEN.into())
            .channel("1")
            .await
            .unwrap_err();
        assert!(matches!(e, DiscordError::Network(_)));
        assert!(!e.to_string().contains(TOKEN));
    }
}
