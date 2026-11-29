//! Shared HTTP client settings for the app's REST calls (GitLab, Google,
//! account validation).

use std::time::Duration;

/// Without these a stalled connection (e.g. after the Mac slept) never returns,
/// and whatever awaits it (a poller, a command the UI waits on) hangs for good.
/// See also the GitHub client's (`github::build_client`).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(30);

/// A `reqwest` client with connect + overall timeouts. A per-request
/// `.timeout(..)` still overrides the overall one.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default()
}
