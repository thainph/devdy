//! Tauri commands the Host UI (U5) invokes to drive Remote Control.
//!
//! Config (relay_url/enabled/device_id) lives in `settings`; secrets
//! (auth_token/session) live in the Keychain (`crate::secrets`). No command ever
//! returns a secret value except the session LINK, which is meant to be shown
//! once as a QR/copy-link and carries the high-entropy `link_secret`
//! out-of-band (never sent to the relay or persisted server-side).

use crate::db::Db;
use crate::remote::audit::{self, AuditEntry};
use crate::remote::protocol::LinkPayload;
use crate::remote::{self, session, RemoteState};
use crate::runs::{BrokerApprovals, RunRegistry};
use serde::Serialize;
use tauri::{AppHandle, State};

/// Snapshot of Remote Control status for the UI badge.
#[derive(Debug, Serialize)]
pub struct RemoteStatus {
    /// Whether the feature is enabled in settings.
    pub enabled: bool,
    /// Whether the agent task is running.
    pub running: bool,
    /// Whether a phone / web controller is attached and authenticated.
    pub connected: bool,
    /// Whether the host socket is up and the relay acked its registration.
    pub relay_online: bool,
    /// Whether the host↔relay socket is down and the agent is retrying (backoff).
    /// Distinct from `connected`: lets the UI show "reconnecting…" during a blip.
    pub reconnecting: bool,
    /// The configured relay URL ("" when unset).
    pub relay_url: String,
    /// Whether an auth token is present in the keyring (never the value).
    pub has_auth_token: bool,
    /// Whether an owner master password is set (never the value). When true a
    /// controller may authenticate with it instead of the per-join OTP.
    pub has_master_password: bool,
    /// The Host device id (generated once), when known.
    pub device_id: Option<String>,
    /// This device's alias (selects its password-login code), when set.
    pub device_alias: Option<String>,
    /// The run the session link was minted for, when a remote session is active.
    /// A multi-run Controller can move beyond it — see `focus_run_id`.
    pub bound_run_id: Option<String>,
    /// The run the Controller is currently looking at. Equals `bound_run_id`
    /// until the Controller opens another run.
    pub focus_run_id: Option<String>,
    /// Every run the Controller is currently streaming.
    pub subscribed_run_ids: Vec<String>,
    /// Whether the bound session has authenticated a controller.
    pub session_authenticated: bool,
    /// Sliding idle expiry (Unix secs) of the bound session, when known.
    pub session_idle_expires_at: Option<u64>,
    /// A clash the relay reported: `{ kind: "device_id" }` (another running
    /// Devdy uses this device id; this one is refused) or
    /// `{ kind: "alias", alias }` (another online device has the same name).
    /// Also pushed as the `remote://device-conflict` event.
    #[serde(rename = "deviceConflict")]
    pub device_conflict: Option<remote::DeviceConflict>,
    /// Why the agent is not connected right now, as a stable code
    /// (`remote::last_error`): `relay_unreachable`, `relay_bad_url`,
    /// `relay_auth_failed`, `relay_unsupported`, `relay_rate_limited`,
    /// `device_id_conflict`, `relay_not_configured`, `token_missing`.
    pub last_error: Option<&'static str>,
    /// Whether the owner opted into keeping the Mac awake while Remote Control
    /// runs (the setting, not whether the assertion is held).
    pub keep_awake: bool,
    /// Whether the idle-sleep assertion is held right now.
    pub keep_awake_active: bool,
}

/// Persist relay config (DATA-001). `auth_token`, when provided (non-empty), is
/// stored in the Keychain (SEC-001) and never in SQLite. An empty/omitted token
/// leaves the stored token unchanged.
#[tauri::command]
pub async fn remote_set_config(
    db: State<'_, Db>,
    relay_url: String,
    auth_token: Option<String>,
) -> Result<(), String> {
    remote::set_setting(db.inner(), remote::KEY_RELAY_URL, relay_url.trim()).await?;
    if let Some(token) = auth_token {
        if !token.trim().is_empty() {
            crate::secrets::set_remote_auth_token(token.trim()).map_err(|e| e.to_string())?;
        }
    }
    let _ = remote::ensure_device_id(db.inner()).await;
    Ok(())
}

/// Enable Remote Control: persist the flag and start the agent (FR-001).
#[tauri::command]
pub async fn remote_enable(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    broker_approvals: State<'_, BrokerApprovals>,
    state: State<'_, RemoteState>,
) -> Result<(), String> {
    remote::set_setting(db.inner(), remote::KEY_ENABLED, "true").await?;
    state
        .start(&app, db.inner(), registry.inner(), broker_approvals.inner())
        .await
}

/// Disable Remote Control: stop the agent and persist the flag.
#[tauri::command]
pub async fn remote_disable(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
) -> Result<(), String> {
    remote::set_setting(db.inner(), remote::KEY_ENABLED, "false").await?;
    state.stop().await;
    Ok(())
}

/// Start (or supersede) a per-session remote link for `run_id`. Mints a fresh
/// [`session::BoundSession`] and returns the [`LinkPayload`] the desktop encodes
/// as a QR / copy-link. The `link_secret` is ONLY in the return value — it is
/// never persisted server-side and never sent to the relay.
///
/// Superseding an existing session tears the old one down first: its relay room
/// is queued for revoke and its persisted session credential deleted, so exactly
/// ONE session is ever bound (single-session invariant).
#[tauri::command]
pub async fn remote_create_session_link(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
    run_id: Option<String>,
) -> Result<LinkPayload, String> {
    let relay_url = remote::get_setting(db.inner(), remote::KEY_RELAY_URL)
        .await
        .ok_or_else(|| "relay URL is not configured".to_string())?;
    if !state.is_running().await {
        return Err("enable Remote Control before starting a session".to_string());
    }
    // The controller drives the whole app; the run only picks where it lands.
    // Without one (paired from the sidebar), the most recently active run.
    let run_id = match run_id.filter(|r| !r.trim().is_empty()) {
        Some(r) => r,
        None => remote::agent::latest_run_id(db.inner())
            .await
            .ok_or_else(|| "start a session first: the controller opens on a run".to_string())?,
    };

    // Supersede any existing bound session: the agent switches its relay listen
    // to the new code (which drops the old code's room), and the old persisted
    // credential is deleted BEFORE binding the new one.
    let _ = crate::secrets::delete_remote_session();

    let bound = session::generate(&run_id)?;
    let link = LinkPayload {
        relay_url,
        host_fingerprint: bound.host_fingerprint.clone(),
        rendezvous_code: bound.rendezvous_code.clone(),
        run_id: run_id.clone(),
        link_secret: bound.link_secret.clone(),
    };
    *state.bound.lock().await = Some(bound);
    // Wake the agent so it announces the persistent rendezvous now.
    state.announce_signal.notify_one();
    state
        .connected
        .store(false, std::sync::atomic::Ordering::SeqCst);

    audit::audit(
        db.inner(),
        None,
        None,
        Some(&run_id),
        "create_session_link",
        audit::RESULT_ACCEPTED,
        None,
    )
    .await;
    Ok(link)
}

/// End the current remote session: close the relay room, delete the persisted
/// session credential, and clear the bound session.
#[tauri::command]
pub async fn remote_end_session(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
) -> Result<(), String> {
    let bound = state.bound.lock().await.take();
    let secret = bound
        .as_ref()
        .map(|b| b.session_secret.clone())
        .or_else(|| crate::secrets::get_remote_session().map(|c| c.session_secret));
    let run_id = bound.map(|b| b.run_id);
    // The devices that subscribed through this session stop being notified.
    if let Some(secret) = secret {
        crate::remote::push::forget_session(db.inner(), &secret).await;
    }
    // The agent sees no bound session and revokes its relay listen + room.
    state.announce_signal.notify_one();
    let _ = crate::secrets::delete_remote_session();
    state.subscriptions.lock().await.clear();
    *state.focus_run_id.lock().await = None;
    state
        .connected
        .store(false, std::sync::atomic::Ordering::SeqCst);
    audit::audit(
        db.inner(),
        None,
        None,
        run_id.as_deref(),
        "end_session",
        audit::RESULT_ACCEPTED,
        None,
    )
    .await;
    Ok(())
}

/// The current pairing OTP for a run, surfaced on demand (so the desktop can
/// re-show the code without waiting for a controller to (re)join).
#[derive(Debug, Serialize)]
pub struct OtpReveal {
    /// The 6-digit code the controller must enter.
    pub otp: String,
    /// Absolute expiry (Unix seconds) of this code.
    pub otp_expires_at: u64,
    /// Remaining OTP attempts before the code is burned.
    pub attempts_left: u8,
}

/// Reveal (minting if none is live) the pairing OTP for the current session, so
/// the Host UI can show it on demand instead of only when a controller joins. A
/// live code is reused so it matches what a controller will actually need.
///
/// The code belongs to the SESSION, not to a run — a paired device can drive any
/// run — so this is not scoped by run id. Returns `None` when nothing is bound.
#[tauri::command]
pub async fn remote_reveal_otp(state: State<'_, RemoteState>) -> Result<Option<OtpReveal>, String> {
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    let mut bound = state.bound.lock().await;
    let Some(b) = bound.as_mut() else {
        return Ok(None);
    };
    let now = Instant::now();
    b.ensure_otp(now);
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok(Some(OtpReveal {
        otp: b.otp.clone(),
        otp_expires_at: now_unix + b.otp_remaining_secs(now),
        attempts_left: b.otp_attempts_left,
    }))
}

/// Sign every controller out of the session: rotate the bound session's
/// reconnect secret (in memory and in the persisted credential) so a stored
/// session token no longer opens the gate. Its holder has to sign in again with
/// the OTP or the master password, which hands out the new token. A controller
/// attached right now keeps its live room until it is kicked or reconnects.
async fn sign_out_controllers(state: &RemoteState) {
    let mut bound = state.bound.lock().await;
    if let Some(b) = bound.as_mut() {
        b.rotate_session_secret();
    }
    if let Some(cred) = crate::secrets::get_remote_session() {
        let cred = session::rotated_credential(cred, bound.as_ref());
        // Failing to persist must not leave the old secret resumable.
        if crate::secrets::set_remote_session(&cred).is_err() {
            let _ = crate::secrets::delete_remote_session();
        }
    }
}

/// Set (or clear) the owner's remote master password. An empty string clears it
/// (falls back to the per-join OTP). Stored in the Keychain, never in SQLite.
///
/// Also signs every controller out (see [`sign_out_controllers`]): a session
/// token obtained with the old password must not outlive it. The controller
/// attached now (possibly the one making this change) keeps working until it
/// reconnects, then signs in with the new password.
#[tauri::command]
pub async fn remote_set_master_password(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
    password: String,
) -> Result<(), String> {
    crate::secrets::set_remote_master_password(&password).map_err(|e| e.to_string())?;
    sign_out_controllers(state.inner()).await;
    // Password login is available exactly while a master password is set.
    state.announce_signal.notify_one();
    let action = if password.trim().is_empty() {
        "clear_master_password"
    } else {
        "set_master_password"
    };
    audit::audit(
        db.inner(),
        None,
        None,
        None,
        action,
        audit::RESULT_ACCEPTED,
        None,
    )
    .await;
    Ok(())
}

/// Name this device (or clear the name with an empty string). The alias picks
/// the password-login code (`devdy-login-v1/<alias>`), so a controller can tell
/// several hosts on one relay apart.
#[tauri::command]
pub async fn remote_set_device_alias(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
    alias: String,
) -> Result<(), String> {
    let alias = alias.trim();
    if !remote::login::valid_alias(alias) {
        return Err(format!(
            "invalid device name: use up to {} lowercase letters, digits or '-'",
            remote::login::MAX_ALIAS_LEN
        ));
    }
    remote::set_setting(db.inner(), remote::KEY_DEVICE_ALIAS, alias).await?;
    // The agent re-arms the login slot on the new code.
    state.announce_signal.notify_one();
    Ok(())
}

/// Kill switch: disconnect AND sign out the Controller currently attached.
/// The session token it holds is rotated away first, so it cannot re-join on
/// its own; it has to sign in again with the OTP or the master password. To
/// keep it out for good the owner changes the master password (or ends the
/// session).
#[tauri::command]
pub async fn remote_kick_controller(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
) -> Result<(), String> {
    // The signed-out session's phones stop being notified (they subscribe
    // again after signing back in).
    let secret = state
        .bound
        .lock()
        .await
        .as_ref()
        .map(|b| b.session_secret.clone());
    if let Some(secret) = secret {
        crate::remote::push::forget_session(db.inner(), &secret).await;
    }
    // Rotate before cutting the room, so a fast re-join already meets the new
    // secret. Done even when nobody is attached right now (e.g. a controller
    // mid-reconnect): the owner asked for it to be signed out.
    sign_out_controllers(state.inner()).await;
    let attached = state.connected.load(std::sync::atomic::Ordering::SeqCst);
    // Nothing to cut: don't leave a stored permit that would kick the next
    // Controller to join.
    if attached && state.is_running().await {
        state.kick_signal.notify_one();
    }
    audit::audit(
        db.inner(),
        None,
        None,
        None,
        "kick_controller",
        audit::RESULT_ACCEPTED,
        None,
    )
    .await;
    Ok(())
}

/// Read the audit log (FR-011). `limit` defaults to 200 when None/<=0.
#[tauri::command]
pub async fn remote_get_audit(
    db: State<'_, Db>,
    limit: Option<i64>,
) -> Result<Vec<AuditEntry>, String> {
    let limit = limit.filter(|n| *n > 0).unwrap_or(200);
    audit::list_audit(db.inner(), limit).await
}

/// Purge the entire audit log (owner-initiated). Returns the number of entries
/// removed so the UI can confirm. Destructive and irreversible — the frontend
/// gates this behind an explicit confirmation.
#[tauri::command]
pub async fn remote_clear_audit(db: State<'_, Db>) -> Result<u64, String> {
    audit::clear_audit(db.inner()).await
}

/// Current Remote Control status for the UI badge.
#[tauri::command]
pub async fn remote_status(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
) -> Result<RemoteStatus, String> {
    let enabled = remote::get_setting(db.inner(), remote::KEY_ENABLED)
        .await
        .map(|v| v == "true")
        .unwrap_or(false);
    let relay_url = remote::get_setting(db.inner(), remote::KEY_RELAY_URL)
        .await
        .unwrap_or_default();
    let device_id = remote::get_setting(db.inner(), remote::KEY_DEVICE_ID).await;
    let device_alias = remote::device_alias(db.inner()).await;
    let (bound_run_id, session_authenticated) = {
        let bound = state.bound.lock().await;
        match bound.as_ref() {
            Some(b) => (Some(b.run_id.clone()), b.authenticated),
            None => (None, false),
        }
    };
    let session_idle_expires_at = crate::secrets::get_remote_session().map(|s| s.idle_expires_at);
    // Only meaningful while a controller is actually attached; a stale focus
    // from a closed session would make the desktop mark the wrong run as live.
    let (focus_run_id, subscribed_run_ids) = if session_authenticated {
        let mut subs: Vec<String> = state.subscriptions.lock().await.iter().cloned().collect();
        subs.sort();
        (state.focus_run_id.lock().await.clone(), subs)
    } else {
        (None, Vec::new())
    };
    Ok(RemoteStatus {
        enabled,
        running: state.is_running().await,
        connected: state.connected.load(std::sync::atomic::Ordering::SeqCst),
        relay_online: state.relay_online.load(std::sync::atomic::Ordering::SeqCst),
        reconnecting: state.reconnecting.load(std::sync::atomic::Ordering::SeqCst),
        relay_url,
        has_auth_token: crate::secrets::has_remote_auth_token(),
        has_master_password: crate::secrets::has_remote_master_password(),
        device_id,
        device_alias,
        bound_run_id,
        focus_run_id,
        subscribed_run_ids,
        session_authenticated,
        session_idle_expires_at,
        device_conflict: state.device_conflict.lock().ok().and_then(|c| c.clone()),
        last_error: state.last_error.lock().ok().and_then(|c| *c),
        keep_awake: remote::keep_awake_enabled(db.inner()).await,
        keep_awake_active: state.keep_awake.active(),
    })
}

/// Turn "keep the Mac awake while Remote Control is on" on or off. Takes
/// effect at once when the agent runs; otherwise on the next enable.
#[tauri::command]
pub async fn remote_set_keep_awake(
    db: State<'_, Db>,
    state: State<'_, RemoteState>,
    enabled: bool,
) -> Result<(), String> {
    let value = if enabled { "true" } else { "false" };
    remote::set_setting(db.inner(), remote::keep_awake::KEY_KEEP_AWAKE, value).await?;
    state.keep_awake.set(enabled && state.is_running().await);
    Ok(())
}

/// Give this Host a new device id, for when the relay reports a `device_id`
/// conflict (this machine's data was copied from another one). Clears the
/// conflict and, when Remote Control runs, reconnects with the new id. Returns
/// the new id.
///
/// The id only names this Host on the relay (its listing and its device-sync
/// code): paired phones (session link, password login), Web Push subscriptions
/// and the audit don't depend on it. Other devices see this one as a new entry
/// in their sync device list.
#[tauri::command]
pub async fn remote_regenerate_device_id(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    broker_approvals: State<'_, BrokerApprovals>,
    state: State<'_, RemoteState>,
) -> Result<String, String> {
    let id = remote::regenerate_device_id(db.inner()).await?;
    remote::set_device_conflict(&app, &state.device_conflict, None);
    if state.is_running().await {
        state.stop().await;
        state
            .start(&app, db.inner(), registry.inner(), broker_approvals.inner())
            .await?;
    }
    Ok(id)
}
