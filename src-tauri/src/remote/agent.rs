//! Outbound WSS client to the relay: register, listen on the rendezvous code,
//! handshake, OTP-gate the first frame, then route (FR-001/003/004/012).
//!
//! The Host dials the relay (never listens), so it always traverses NAT. One
//! long-lived connection carries: the `register_host` control frame (SEC-001
//! auth_token from keyring), a `create_pair` that makes the relay route joins
//! on the bound session's rendezvous code to this connection, the E2E
//! handshake over a `control` data frame, sealed `stream` frames outbound, and
//! `cmd` frames inbound.
//!
//! Reconnect model (kept deliberately simple):
//! - Every relay `room_ready` (other than the `armed` ack) is a Controller that
//!   just joined. The newest join always wins — the relay already dropped the
//!   previous room — so the Host drops its old room and re-runs the handshake.
//! - Any socket problem (error, close, 45 s of silence, dial timeout) ends the
//!   connection; the loop re-dials with capped backoff and listens again.
//!
//! ONE `BoundSession` at a time. When a controller joins, the host mints a
//! 6-digit OTP shown on the desktop; the first sealed frame is opened by trying
//! `KDF(link_secret, session_secret)` (reconnect) then `KDF(link_secret, otp)`
//! (pairing) — whichever opens authenticates the session. On success the host
//! mints a durable session token (sliding 7-day idle).

use crate::db::Db;
use crate::remote::audit;
use crate::remote::bus::RemoteBus;
use crate::remote::command::{CommandRateLimiter, IdempotencyGuard};
use crate::remote::forwarder::{forward_loop, SeqCounter};
use crate::remote::handler::{handle, HandlerCtx};
use crate::remote::outbound::OutboundTx;
use crate::remote::protocol::{
    CmdPayload, Envelope, FrameType, HandshakePayload, StreamPayload, FEATURE_MULTI_RUN,
    FEATURE_OUTPUT_BATCH,
};
use crate::remote::session::BoundSession;
use crate::runs::{BrokerApprovals, RunRegistry};
use futures_util::{SinkExt, StreamExt};
use remote_e2e::{derive_effective_psk, host_fingerprint, Session};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex as TokioMutex;
use tokio_tungstenite::tungstenite::Message;

/// Min/max reconnect backoff (BR-010): start at 1 s, cap at 15 s. The cap is
/// what a Controller waits, worst case, after the relay comes back.
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(15);

/// `d` spread by ±20 %, so Hosts dropped by the same relay restart do not all
/// redial in the same instant.
fn jittered(d: Duration) -> Duration {
    use rand::Rng;
    d.mul_f64(rand::thread_rng().gen_range(0.8..=1.2))
}

/// Re-persisting the reconnect credential only to slide its idle expiry is
/// skipped while the stored expiry is within this many seconds of the new one.
const SESSION_REWRITE_SLACK_SECS: u64 = 3600;

/// Whether `new` must be written to the Keychain over `stored`: a different
/// credential, or the same one whose idle expiry moved by more than
/// [`SESSION_REWRITE_SLACK_SECS`].
fn session_needs_write(
    stored: Option<&crate::secrets::RemoteSession>,
    new: &crate::secrets::RemoteSession,
) -> bool {
    let Some(old) = stored else { return true };
    old.run_id != new.run_id
        || old.rendezvous_code != new.rendezvous_code
        || old.session_secret != new.session_secret
        || old.host_pub != new.host_pub
        || old.host_secret != new.host_secret
        || old.link_secret != new.link_secret
        || old.idle_expires_at.abs_diff(new.idle_expires_at) > SESSION_REWRITE_SLACK_SECS
}

/// Wait before dialing again after the relay refused this Host because another
/// running Devdy uses the same device id. Retrying fast cannot help (the other
/// one stays connected); a new device id (`remote_regenerate_device_id`)
/// restarts the agent straight away.
const DEVICE_CONFLICT_RETRY: Duration = Duration::from_secs(300);

/// Wait after a FIRST `device_id_conflict` before checking again, unreported:
/// longer than the relay's peer liveness timeout (45 s), so the half-open
/// socket of this same machine's previous launch (killed app, lost network)
/// is gone by then. Only a second refusal in a row is a real conflict.
const DEVICE_CONFLICT_RECHECK: Duration = Duration::from_secs(60);

/// After `refusals` `device_id_conflict`s in a row: how long to wait, and
/// whether to report the conflict.
fn device_conflict_wait(refusals: u32) -> (Duration, bool) {
    if refusals <= 1 {
        (DEVICE_CONFLICT_RECHECK, false)
    } else {
        (DEVICE_CONFLICT_RETRY, true)
    }
}

/// How often the device-sync listen is re-armed while serving. Re-arming the
/// same code is a no-op for the relay, and it restores a listen the relay
/// dropped without telling us (older relays, when another connection took the
/// code over and then went away).
const SYNC_REARM_INTERVAL: Duration = Duration::from_secs(60);

/// Minimum gap between two re-arms triggered by `listen_superseded`, so two
/// live apps fighting over the same code can't ping-pong faster than this.
const SYNC_REARM_MIN_GAP: Duration = Duration::from_secs(10);

/// Upper bound on dialing the relay (DNS + TCP + TLS + WS upgrade). Without it a
/// dial started during a network change or right after wake can hang forever,
/// and the agent never gets back to its reconnect loop.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Heartbeat cadence to the relay. Well under the typical 60 s idle cutoff of
/// proxies/load-balancers so an idle (post-run) socket is never reaped. Matched
/// to the Controller's 15 s cadence so both liveness watchdogs share the same
/// arithmetic (2 missed beats + slack).
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Zombie-socket watchdog. The relay echoes every keepalive (and pings), so a
/// live host↔relay socket receives an inbound frame at least every
/// [`KEEPALIVE_INTERVAL`]. If
/// nothing arrives for this long the socket has gone half-open (proxy idle-reap,
/// laptop sleep, network change) with no TCP close — the read stream would
/// otherwise block forever and the Host would sit falsely "connected" while the
/// relay has already told the Controller `peer_left`. This is the Host-side
/// mirror of the Controller's `LIVENESS_TIMEOUT_MS`.
const LIVENESS_TIMEOUT: Duration = Duration::from_secs(45);

/// How often the liveness watchdog checks the inbound clock. Small relative to
/// [`LIVENESS_TIMEOUT`] so detection latency is close to the timeout itself.
const LIVENESS_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// If wall-clock time advanced this much more than monotonic time between two
/// liveness checks, the machine was asleep. Monotonic time stops during sleep on
/// macOS, so the silence watchdog alone would wait a full window after wake;
/// the socket is certainly dead by then, so re-dial straight away.
const SLEEP_JUMP: Duration = Duration::from_secs(20);

/// Sliding idle window for a remote session token: 7 days of inactivity. The
/// phone is a "check and lock" companion, so re-typing an OTP after every
/// screen lock defeats it; kick / revoke / end session at the desktop still
/// end it at once.
pub const IDLE_TTL_SECS: u64 = 7 * 24 * 3600;

/// Current wall-clock time as Unix seconds (0 if the clock is before the epoch).
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Shared, connection-independent handle to the idle deadline. The handler
/// slides it forward on each accepted command; reconnect reads it to decide if
/// the session token is still valid. Stored as Unix seconds.
pub type IdleClock = Arc<AtomicU64>;

fn should_ignore_handshake(
    active_room_id: Option<&str>,
    pending_room_id: Option<&str>,
    incoming_room_id: &str,
) -> bool {
    active_room_id.is_some() || pending_room_id != Some(incoming_room_id)
}

/// Immutable-ish config for one agent run.
#[derive(Clone)]
pub struct AgentConfig {
    pub relay_url: String,
    pub device_id: String,
}

/// Shared deps the agent needs to service commands.
#[derive(Clone)]
pub struct AgentDeps {
    pub app: AppHandle,
    pub db: Db,
    pub registry: RunRegistry,
    pub broker_approvals: BrokerApprovals,
    pub bus: RemoteBus,
    /// The single bound remote session (set by `remote_create_session_link`).
    pub bound: Arc<TokioMutex<Option<BoundSession>>>,
    /// Whether a phone / web controller is attached and authenticated.
    pub connected: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the host socket is up and the relay acked `register_host`.
    pub relay_online: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the host↔relay socket is down and the agent is retrying (backoff),
    /// surfaced to the desktop badge as "reconnecting…".
    pub reconnecting: Arc<std::sync::atomic::AtomicBool>,
    /// Wakes the agent whenever the bound session changes (new link, or ended)
    /// so it re-syncs what it listens on with the relay.
    pub announce_signal: Arc<tokio::sync::Notify>,
    /// Owner kill switch: drop the current Controller room.
    pub kick_signal: Arc<tokio::sync::Notify>,
    /// Runs the Controller is streaming (shared with the handler + forwarder).
    pub subscriptions: crate::remote::RunSubscriptions,
    /// The run the Controller is currently viewing.
    pub focus_run_id: crate::remote::FocusRun,
    /// Device id / alias clash reported by the relay (see `remote_status`).
    pub device_conflict: crate::remote::ConflictSlot,
    /// Why this Host is not connected right now (see `remote::last_error`).
    pub last_error: crate::remote::ErrorSlot,
}

/// Run the agent until `stop` fires. Reconnect loop with capped backoff.
pub async fn run_agent(
    config: AgentConfig,
    deps: AgentDeps,
    auth_token: String,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut backoff = BACKOFF_MIN;
    let mut conflict_refusals = 0u32;
    loop {
        if *stop.borrow() {
            break;
        }
        let started = Instant::now();
        let outcome = connect_once(&config, &deps, &auth_token, &mut stop).await;
        match outcome {
            ConnectOutcome::Stopped => break,
            ConnectOutcome::DeviceConflict => {
                deps.connected.store(false, Ordering::SeqCst);
                deps.relay_online.store(false, Ordering::SeqCst);
                deps.reconnecting.store(false, Ordering::SeqCst);
                conflict_refusals += 1;
                let (wait, report) = device_conflict_wait(conflict_refusals);
                if report {
                    crate::remote::set_last_error(
                        &deps.last_error,
                        Some(crate::remote::last_error::DEVICE_ID_CONFLICT),
                    );
                    crate::remote::set_device_conflict(
                        &deps.app,
                        &deps.device_conflict,
                        Some(crate::remote::DeviceConflict::device_id()),
                    );
                }
                tracing::warn!(
                    event = "remote_device_id_conflict_wait",
                    secs = wait.as_secs(),
                    report
                );
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = stop.changed() => { if *stop.borrow() { break; } }
                }
                backoff = BACKOFF_MIN;
            }
            ConnectOutcome::Disconnected => {
                conflict_refusals = 0;
                deps.connected.store(false, Ordering::SeqCst);
                deps.relay_online.store(false, Ordering::SeqCst);
                // The socket is down and we're about to wait+retry — surface this
                // as "reconnecting…" on the desktop (cleared once we reconnect).
                deps.reconnecting.store(true, Ordering::SeqCst);
                if started.elapsed() > Duration::from_secs(30) {
                    backoff = BACKOFF_MIN;
                }
                let wait = jittered(backoff);
                tracing::info!(
                    event = "remote_reconnect_wait",
                    ms = wait.as_millis() as u64
                );
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = stop.changed() => { if *stop.borrow() { break; } }
                }
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
    }
    deps.connected.store(false, Ordering::SeqCst);
    deps.relay_online.store(false, Ordering::SeqCst);
    deps.reconnecting.store(false, Ordering::SeqCst);
    tracing::info!(event = "remote_agent_stopped");
}

enum ConnectOutcome {
    Stopped,
    Disconnected,
    /// The relay refused this Host: another running Devdy has its device id.
    DeviceConflict,
}

/// One connection lifecycle: dial → register → serve until the socket drops.
async fn connect_once(
    config: &AgentConfig,
    deps: &AgentDeps,
    auth_token: &str,
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> ConnectOutcome {
    let dial = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_with_config(
            &config.relay_url,
            Some(crate::remote::ws_config()),
            false,
        ),
    );
    let ws = tokio::select! {
        _ = stop.changed() => return ConnectOutcome::Stopped,
        r = dial => match r {
            Ok(Ok((ws, _resp))) => ws,
            Ok(Err(e)) => {
                tracing::warn!(event = "remote_connect_failed", error = %e);
                crate::remote::set_last_error(
                    &deps.last_error,
                    Some(crate::remote::last_error::for_dial_error(&e)),
                );
                return ConnectOutcome::Disconnected;
            }
            Err(_) => {
                tracing::warn!(event = "remote_connect_timeout");
                crate::remote::set_last_error(
                    &deps.last_error,
                    Some(crate::remote::last_error::RELAY_UNREACHABLE),
                );
                return ConnectOutcome::Disconnected;
            }
        },
    };
    tracing::info!(event = "remote_connected", url = %config.relay_url);
    // Socket is back up; leave "reconnecting" even before a controller authenticates.
    deps.reconnecting.store(false, Ordering::SeqCst);

    let (mut sink, mut stream) = ws.split();

    // Depth-aware queue: live stream/output is shed when the Controller's link
    // cannot keep up, so a slow phone never grows Host memory without bound.
    let (out_tx, mut out_rx) = crate::remote::outbound::channel();
    let writer = tokio::spawn(async move {
        while let Some(env) = out_rx.recv().await {
            match serde_json::to_string(&env) {
                Ok(text) => {
                    if sink.send(Message::Text(text)).await.is_err() {
                        break;
                    }
                }
                Err(e) => tracing::warn!(event = "remote_serialize_error", error = %e),
            }
        }
        let _ = sink.close().await;
    });

    // Register the Host (FR-001, SEC-001 token from keyring), listed for
    // device sync while it can serve one.
    let mut listed = sync_listing(deps).await;
    if out_tx
        .send(Envelope::register_host_listed(
            config.device_id.clone(),
            auth_token.to_string(),
            listed.clone(),
        ))
        .is_err()
    {
        writer.abort();
        return ConnectOutcome::Disconnected;
    }

    // Rehydrate a bound session from a persisted (non-expired) session token so a
    // controller can reconnect without an OTP after an app/relay restart.
    rehydrate_bound_if_empty(deps).await;
    // A fresh socket has no authenticated controller yet, whatever the last
    // connection had.
    if let Some(b) = deps.bound.lock().await.as_mut() {
        b.authenticated = false;
    }

    // The rendezvous code this connection listens on (None = not listening).
    let mut listening: Option<String> = None;
    // Password login: the code the login slot is armed with (None = not
    // listening), and the login room currently mid-handshake (if any).
    let mut login_listening: Option<String> = None;
    let mut login: Option<LoginPending> = None;
    // Device sync: the code the sync slot is armed with, and the pull in flight.
    let mut sync_listening: Option<String> = None;
    let mut sync: Option<crate::device_sync::host::SyncPending> = None;

    let seq = Arc::new(SeqCounter::default());
    let rate = Arc::new(TokioMutex::new(CommandRateLimiter::new(Instant::now())));
    let idem = Arc::new(TokioMutex::new(IdempotencyGuard::new()));
    let idle: IdleClock = Arc::new(AtomicU64::new(0));
    // The active room + session, once authenticated.
    let mut room_ctx: Option<Arc<HandlerCtx>> = None;
    // The offered E2E session (post-handshake, pre-auth). Used to try opening the
    // first sealed frame at the OTP gate.
    let mut pending_room: Option<String> = None;
    let mut forward_task: Option<tokio::task::JoinHandle<()>> = None;

    sync_listen(
        deps,
        &out_tx,
        &mut listening,
        &mut room_ctx,
        &mut pending_room,
        &mut forward_task,
    )
    .await;
    sync_login_listen(deps, &out_tx, &mut login_listening, &mut login).await;
    sync_device_sync_listen(&config.device_id, &out_tx, &mut sync_listening, &mut sync);

    // Heartbeat: keep the host↔relay socket warm through idle-killing proxies
    // once a run stops streaming. Carries the ACTIVE room id (if any) so the relay
    // also refreshes that room's idle clock; empty otherwise (pure socket warming).
    let mut keepalive = tokio::time::interval(KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Zombie-socket watchdog: the relay echoes every keepalive, so any live socket
    // delivers an inbound frame within KEEPALIVE_INTERVAL. `last_inbound` is primed
    // to now (the socket just connected) so the check measures silence from here.
    let mut last_inbound = Instant::now();
    // Device sync: re-arm its listen now and then (see SYNC_REARM_INTERVAL).
    let mut sync_rearm = tokio::time::interval_at(
        tokio::time::Instant::now() + SYNC_REARM_INTERVAL,
        SYNC_REARM_INTERVAL,
    );
    sync_rearm.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_sync_arm = Instant::now();

    let mut liveness = tokio::time::interval(LIVENESS_CHECK_INTERVAL);
    liveness.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_check = (Instant::now(), SystemTime::now());

    let result = loop {
        tokio::select! {
            _ = stop.changed() => {
                if *stop.borrow() { break ConnectOutcome::Stopped; }
            }
            _ = keepalive.tick() => {
                let room_id = room_ctx.as_ref().map(|c| c.room_id.clone()).unwrap_or_default();
                if out_tx.send(Envelope::keepalive(room_id)).is_err() {
                    break ConnectOutcome::Disconnected;
                }
            }
            _ = sync_rearm.tick() => {
                if let Some(frame) = crate::device_sync::host::rearm_frame(sync_listening.as_deref()) {
                    let _ = out_tx.send(frame);
                    last_sync_arm = Instant::now();
                }
            }
            _ = liveness.tick() => {
                // No inbound frame (not even the relay's keepalive echo) for the
                // whole window ⇒ the socket is half-open. Drop it so the reconnect
                // loop dials a fresh one; this also flips `connected` to false so
                // the UI stops lying, and re-announces the rendezvous on reconnect
                // so the Controller can resume.
                if last_inbound.elapsed() >= LIVENESS_TIMEOUT {
                    tracing::warn!(
                        event = "remote_liveness_timeout",
                        silent_secs = last_inbound.elapsed().as_secs(),
                    );
                    break ConnectOutcome::Disconnected;
                }
                let (mono, wall) = (Instant::now(), SystemTime::now());
                let wall_delta = wall.duration_since(last_check.1).unwrap_or_default();
                let mono_delta = mono.duration_since(last_check.0);
                last_check = (mono, wall);
                if wall_delta > mono_delta + SLEEP_JUMP {
                    tracing::info!(event = "remote_wake_redial", slept_secs = (wall_delta - mono_delta).as_secs());
                    break ConnectOutcome::Disconnected;
                }
            }
            _ = deps.announce_signal.notified() => {
                sync_listen(deps, &out_tx, &mut listening, &mut room_ctx, &mut pending_room, &mut forward_task).await;
                sync_login_listen(deps, &out_tx, &mut login_listening, &mut login).await;
                // Alias or master password changed: re-register to update the
                // listing (same socket; the relay just replaces it).
                let want = sync_listing(deps).await;
                if want != listed {
                    let _ = out_tx.send(Envelope::register_host_listed(
                        config.device_id.clone(),
                        auth_token.to_string(),
                        want.clone(),
                    ));
                    listed = want;
                }
                sync_device_sync_listen(&config.device_id, &out_tx, &mut sync_listening, &mut sync);
            }
            _ = deps.kick_signal.notified() => {
                kick_room(deps, &out_tx, &mut room_ctx, &mut pending_room, &mut forward_task).await;
            }
            msg = stream.next() => {
                let Some(msg) = msg else { break ConnectOutcome::Disconnected; };
                let msg = match msg {
                    Ok(m) => m,
                    Err(e) => {
                        tracing::debug!(event = "remote_ws_read_error", error = %e);
                        break ConnectOutcome::Disconnected;
                    }
                };
                // Any inbound frame — including the relay's keepalive echo and
                // WS ping/pong — proves the socket is alive; refresh the watchdog.
                last_inbound = Instant::now();
                let text = match msg {
                    Message::Text(t) => t,
                    Message::Close(_) => break ConnectOutcome::Disconnected,
                    Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => continue,
                };
                let env: Envelope = match serde_json::from_str(&text) {
                    Ok(e) => e,
                    Err(_) => { tracing::debug!(event = "remote_bad_frame"); continue; }
                };
                // Another running Devdy holds this device id: stop dialing fast.
                if env.t == FrameType::Error && env.code.as_deref() == Some("device_id_conflict") {
                    // Reported by `run_agent` only if it happens again.
                    tracing::warn!(event = "remote_device_id_conflict");
                    break ConnectOutcome::DeviceConflict;
                }
                // The relay acked `register_host`: whatever clash it reported
                // before is over (an alias clash, if still there, follows).
                if env.t == FrameType::Control && env.room_id.is_empty() && env.code.as_deref() == Some("ok") {
                    deps.relay_online.store(true, Ordering::SeqCst);
                    deps.reconnecting.store(false, Ordering::SeqCst);
                    crate::remote::set_device_conflict(&deps.app, &deps.device_conflict, None);
                    crate::remote::set_last_error(&deps.last_error, None);
                }
                if env.t == FrameType::Error && env.code.as_deref() == Some("alias_conflict") {
                    let alias = env.alias.as_deref().unwrap_or_default();
                    tracing::warn!(event = "remote_alias_conflict");
                    crate::remote::set_device_conflict(
                        &deps.app,
                        &deps.device_conflict,
                        Some(crate::remote::DeviceConflict::alias(alias)),
                    );
                    continue;
                }
                // Another connection took over our device-sync code: arm it
                // again (at most every SYNC_REARM_MIN_GAP; the periodic re-arm
                // covers the rest).
                if crate::device_sync::host::lost_sync_listen(&env) {
                    tracing::warn!(event = "device_sync_listen_superseded");
                    if last_sync_arm.elapsed() >= SYNC_REARM_MIN_GAP {
                        if let Some(frame) = crate::device_sync::host::rearm_frame(sync_listening.as_deref()) {
                            let _ = out_tx.send(frame);
                            last_sync_arm = Instant::now();
                        }
                    }
                    continue;
                }
                // The relay refused something this connection depends on (our
                // listen hit the cap / rate limit, or we are not registered).
                // Re-dial so the listen is re-established instead of sitting on
                // a socket no controller can reach.
                if env.t == FrameType::Error && relay_error_needs_redial(env.code.as_deref()) {
                    crate::remote::set_last_error(
                        &deps.last_error,
                        crate::remote::last_error::for_relay_error(env.code.as_deref()),
                    );
                    tracing::warn!(
                        event = "remote_relay_error_redial",
                        code = env.code.as_deref().unwrap_or(""),
                        message = env.message.as_deref().unwrap_or("")
                    );
                    break ConnectOutcome::Disconnected;
                }
                // Device-sync and password-login frames are self-contained;
                // everything else is the session path.
                if crate::device_sync::host::is_sync_frame(&env, sync.as_ref()) {
                    crate::device_sync::host::handle_frame(env, &deps.app, &deps.db, &out_tx, &seq, &mut sync).await;
                    continue;
                }
                if login_frame(&env, login.as_ref()) {
                    handle_login_frame(
                        env, deps, &out_tx, &seq, &mut login,
                        &mut listening, &mut room_ctx, &mut pending_room, &mut forward_task,
                    ).await;
                    continue;
                }
                dispatch_inbound(
                    env, config, deps, &out_tx, &seq, &rate, &idem, &idle,
                    &mut room_ctx, &mut pending_room, &mut forward_task,
                ).await;
            }
        }
    };

    // The room died with the socket; make the desktop state say so now rather
    // than after the next successful dial.
    drop_room(deps, &mut room_ctx, &mut pending_room, &mut forward_task).await;
    drop(out_tx);
    writer.abort();
    result
}

/// Relay errors that leave this connection useless (see the read loop).
fn relay_error_needs_redial(code: Option<&str>) -> bool {
    matches!(
        code,
        Some("bad_request" | "rate_limited" | "forbidden" | "auth_failed")
    )
}

/// Make what this connection listens on match the bound session:
/// - new/changed session → `create_pair` with its code (the relay drops the old
///   code and its room by itself),
/// - session ended → `revoke` everything.
///
/// Either change invalidates the current room, so it is dropped locally too.
async fn sync_listen(
    deps: &AgentDeps,
    out_tx: &OutboundTx,
    listening: &mut Option<String>,
    room_ctx: &mut Option<Arc<HandlerCtx>>,
    pending_room: &mut Option<String>,
    forward_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    let want = deps
        .bound
        .lock()
        .await
        .as_ref()
        .map(|b| b.rendezvous_code.clone());
    if want == *listening {
        return;
    }
    if listening.is_some() {
        drop_room(deps, room_ctx, pending_room, forward_task).await;
    }
    match &want {
        Some(code) => {
            let _ = out_tx.send(Envelope::create_pair_persistent(code.clone(), true));
        }
        None => {
            let _ = out_tx.send(Envelope::revoke(String::new()));
        }
    }
    *listening = want;
}

/// What this Host is listed as for device sync: `(alias, app version)` while
/// a master password is set (pulls need it), otherwise not listed.
async fn sync_listing(deps: &AgentDeps) -> Option<(String, String)> {
    if !crate::secrets::has_remote_master_password() {
        return None;
    }
    let alias = crate::remote::device_alias(&deps.db)
        .await
        .unwrap_or_default();
    Some((alias, deps.app.package_info().version.to_string()))
}

/// Listen on this device's sync code exactly while a master password is set.
fn sync_device_sync_listen(
    device_id: &str,
    out_tx: &OutboundTx,
    sync_listening: &mut Option<String>,
    sync: &mut Option<crate::device_sync::host::SyncPending>,
) {
    use crate::device_sync::host::{listen_code, listen_frame};
    let want = listen_code(device_id, crate::secrets::has_remote_master_password());
    if let Some(frame) = listen_frame(sync_listening.as_deref(), want.as_deref()) {
        *sync = None;
        let _ = out_tx.send(frame);
    }
    *sync_listening = want;
}

/// A password-login handshake in progress on the login slot.
struct LoginPending {
    room_id: String,
    /// Ephemeral keypair for this attempt only (not the session's).
    keypair: remote_e2e::Keypair,
    controller_pub: Option<Vec<u8>>,
}

/// Listen on the login slot exactly while a master password is set, on this
/// device's login code (which follows the device alias).
async fn sync_login_listen(
    deps: &AgentDeps,
    out_tx: &OutboundTx,
    login_listening: &mut Option<String>,
    login: &mut Option<LoginPending>,
) {
    let want = if crate::secrets::has_remote_master_password() {
        let alias = crate::remote::device_alias(&deps.db).await;
        Some(crate::remote::login::login_code(alias.as_deref()))
    } else {
        None
    };
    if let Some(frame) = login_listen_frame(login_listening.as_deref(), want.as_deref()) {
        // Either change kills the login room mid-handshake.
        *login = None;
        let _ = out_tx.send(frame);
    }
    *login_listening = want;
}

/// The frame that moves the login slot from `current` to `want`, if any.
/// A new code is a plain `create_pair` on the same slot: the relay replaces
/// the old code (and its room) by itself.
fn login_listen_frame(current: Option<&str>, want: Option<&str>) -> Option<Envelope> {
    use crate::remote::login::LOGIN_SLOT;
    if current == want {
        return None;
    }
    Some(match want {
        Some(code) => Envelope::create_pair_slot(code, LOGIN_SLOT),
        None => Envelope::revoke_slot(LOGIN_SLOT),
    })
}

/// Whether `env` belongs to the password-login flow.
fn login_frame(env: &Envelope, login: Option<&LoginPending>) -> bool {
    if env.t == FrameType::RoomReady {
        return env.slot.as_deref() == Some(crate::remote::login::LOGIN_SLOT);
    }
    login.is_some_and(|l| !env.room_id.is_empty() && l.room_id == env.room_id)
}

/// Drive one password-login frame: offer the handshake on join, keep the
/// controller key from the answer, and grant (or refuse) on the first sealed
/// frame.
#[allow(clippy::too_many_arguments)]
async fn handle_login_frame(
    env: Envelope,
    deps: &AgentDeps,
    out_tx: &OutboundTx,
    seq: &Arc<SeqCounter>,
    login: &mut Option<LoginPending>,
    listening: &mut Option<String>,
    room_ctx: &mut Option<Arc<HandlerCtx>>,
    pending_room: &mut Option<String>,
    forward_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    use base64::Engine as _;
    match env.t {
        FrameType::RoomReady => {
            if env.code.as_deref() == Some("armed") || env.room_id.is_empty() {
                return;
            }
            let keypair = remote_e2e::Keypair::generate();
            let Ok(fp) = host_fingerprint(&keypair.public) else {
                return;
            };
            let offer = HandshakePayload::HsOffer {
                host_pub: crate::remote::pairing_hex(&keypair.public),
                host_fingerprint: fp,
            };
            if let Ok(json) = serde_json::to_vec(&offer) {
                let cipher = base64::engine::general_purpose::STANDARD.encode(json);
                let _ = out_tx.send(Envelope::data(
                    FrameType::Control,
                    &env.room_id,
                    cipher,
                    seq.next(),
                ));
            }
            tracing::info!(event = "remote_login_offered", room_id = %env.room_id);
            *login = Some(LoginPending {
                room_id: env.room_id,
                keypair,
                controller_pub: None,
            });
        }
        FrameType::Control => {
            let Some(l) = login.as_mut() else { return };
            let Some(json) = env
                .cipher
                .as_deref()
                .and_then(|c| base64::engine::general_purpose::STANDARD.decode(c).ok())
            else {
                return;
            };
            if let Ok(HandshakePayload::HsAnswer { controller_pub }) = serde_json::from_slice(&json)
            {
                l.controller_pub =
                    crate::remote::pairing_unhex(&controller_pub).filter(|b| b.len() == 32);
            }
        }
        FrameType::Cmd => {
            let Some(l) = login.as_ref() else { return };
            let (Some(controller_pub), Some(cipher)) =
                (l.controller_pub.clone(), env.cipher.clone())
            else {
                return;
            };
            let room_id = l.room_id.clone();
            let allowed = crate::remote::login::FAILURES
                .lock()
                .map(|mut f| f.allow(Instant::now()))
                .unwrap_or(false);
            if !allowed {
                tracing::warn!(event = "remote_login_throttled");
                audit::audit(
                    &deps.db,
                    None,
                    Some(&room_id),
                    None,
                    "login",
                    audit::RESULT_REJECTED,
                    Some("throttled"),
                )
                .await;
                // Closing the room is the refusal signal the controller sees.
                let _ = out_tx.send(Envelope::revoke(room_id));
                *login = None;
                return;
            }
            let Some(password) = crate::secrets::get_remote_master_password() else {
                return;
            };
            let Ok(psk) =
                tokio::task::spawn_blocking(move || crate::remote::login::login_psk(&password))
                    .await
            else {
                return;
            };
            let opened = Session::new(&psk, &l.keypair, &controller_pub)
                .ok()
                .and_then(|s| s.open(&cipher).ok().map(|pt| (s, pt)));
            let Some((session, _)) = opened else {
                if let Ok(mut f) = crate::remote::login::FAILURES.lock() {
                    f.record_failure(Instant::now());
                }
                tracing::warn!(event = "remote_login_failed", room_id = %room_id);
                audit::audit(
                    &deps.db,
                    None,
                    Some(&room_id),
                    None,
                    "login",
                    audit::RESULT_REJECTED,
                    Some("bad_password"),
                )
                .await;
                let _ = out_tx.send(Envelope::revoke(room_id));
                *login = None;
                return;
            };
            // Hand out a full session link + token; mint a
            // session when none is bound or the bound one cannot be re-entered
            // (no link secret: persisted before it was stored).
            let Some(grant) = ensure_grantable_session(deps).await else {
                tracing::warn!(event = "remote_login_no_run");
                return;
            };
            sync_listen(
                deps,
                out_tx,
                listening,
                room_ctx,
                pending_room,
                forward_task,
            )
            .await;
            if let Ok(json) = serde_json::to_vec(&grant) {
                let c = session.seal(&json);
                let _ = out_tx.send(Envelope::data(FrameType::Stream, &room_id, c, seq.next()));
            }
            // Done with the login room; the Controller continues on the session.
            let _ = out_tx.send(Envelope::revoke(room_id.clone()));
            *login = None;
            audit::audit(
                &deps.db,
                None,
                Some(&room_id),
                None,
                "login",
                audit::RESULT_ACCEPTED,
                None,
            )
            .await;
            tracing::info!(event = "remote_login_granted", room_id = %room_id);
        }
        FrameType::PeerLeft | FrameType::Error => {
            *login = None;
        }
        _ => {}
    }
}

/// The bound session's link + token, minting a session first when nothing
/// usable is bound. `None` when there is no run to bind to. The token is the
/// CURRENT session secret, so a controller signed out by a rotation (kill
/// switch, password change) gets a working one back by signing in.
async fn ensure_grantable_session(deps: &AgentDeps) -> Option<StreamPayload> {
    let current_run = {
        let bound = deps.bound.lock().await;
        match bound.as_ref() {
            Some(b) if !b.link_secret.is_empty() => return Some(grant_of(b)),
            Some(b) => Some(b.run_id.clone()),
            None => None,
        }
    };
    let run_id = match current_run {
        Some(r) => r,
        None => latest_run_id(&deps.db).await?,
    };
    let fresh = crate::remote::session::generate(&run_id).ok()?;
    let _ = crate::secrets::delete_remote_session();
    let grant = grant_of(&fresh);
    *deps.bound.lock().await = Some(fresh);
    Some(grant)
}

/// The most recently active run: where a controller lands when no run was
/// picked for it.
pub(crate) async fn latest_run_id(db: &Db) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT id FROM runs ORDER BY COALESCE(last_activity_at, finished_at, started_at, created_at) DESC LIMIT 1",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
}

fn grant_of(b: &BoundSession) -> StreamPayload {
    StreamPayload::LoginGranted {
        host_fingerprint: b.host_fingerprint.clone(),
        rendezvous_code: b.rendezvous_code.clone(),
        run_id: b.run_id.clone(),
        link_secret: b.link_secret.clone(),
        token: b.session_secret.clone(),
    }
}

/// Forget the current room (authenticated or mid-handshake): stop forwarding,
/// require the OTP/token gate again, and tell the desktop.
async fn drop_room(
    deps: &AgentDeps,
    room_ctx: &mut Option<Arc<HandlerCtx>>,
    pending_room: &mut Option<String>,
    forward_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    if let Some(t) = forward_task.take() {
        t.abort();
    }
    *pending_room = None;
    let had_ctx = room_ctx.take().is_some();
    let run_id = {
        let mut bound = deps.bound.lock().await;
        match bound.as_mut() {
            Some(b) => {
                b.authenticated = false;
                // The handshake belonged to that room; a gate frame must only
                // ever open with the CURRENT room's controller key.
                b.controller_pub = None;
                b.run_id.clone()
            }
            None => String::new(),
        }
    };
    deps.connected.store(false, Ordering::SeqCst);
    {
        use tauri::Manager;
        if let Some(state) = deps.app.try_state::<crate::remote::RemoteState>() {
            state.push.controller_detached();
        }
    }
    if had_ctx {
        let _ = deps
            .app
            .emit("remote://disconnected", Disconnected { run_id });
    }
}

/// Owner kill switch: close the current Controller room on the relay (the
/// listen stays armed) and forget it here. `remote_kick_controller` has already
/// rotated the session secret, so the Controller's re-join is rejected at the
/// gate until it signs in again.
async fn kick_room(
    deps: &AgentDeps,
    out_tx: &OutboundTx,
    room_ctx: &mut Option<Arc<HandlerCtx>>,
    pending_room: &mut Option<String>,
    forward_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    let room_id = room_ctx
        .as_ref()
        .map(|c| c.room_id.clone())
        .or_else(|| pending_room.clone());
    let Some(room_id) = room_id else { return };
    tracing::info!(event = "remote_controller_kicked", room_id = %room_id);
    let _ = out_tx.send(Envelope::revoke(room_id));
    drop_room(deps, room_ctx, pending_room, forward_task).await;
}

/// If nothing is bound, rebuild a bound session from a persisted, non-expired
/// session token so a controller can reconnect without an OTP.
async fn rehydrate_bound_if_empty(deps: &AgentDeps) {
    let mut bound = deps.bound.lock().await;
    if bound.is_some() {
        return;
    }
    let Some(cred) = crate::secrets::get_remote_session() else {
        return;
    };
    if cred.idle_expires_at <= now_unix() {
        // Idle window elapsed: drop the token so the controller falls back to OTP.
        let _ = crate::secrets::delete_remote_session();
        let _ = deps.app.emit(
            "remote://session-expired",
            SessionExpired {
                run_id: cred.run_id,
            },
        );
        return;
    }
    match crate::remote::session::rehydrate(&cred) {
        Ok(b) => {
            tracing::info!(event = "remote_session_rehydrated", run_id = %b.run_id);
            *bound = Some(b);
        }
        Err(e) => tracing::warn!(event = "remote_session_rehydrate_failed", error = %e),
    }
}

/// Handle one inbound relay frame.
#[allow(clippy::too_many_arguments)]
async fn dispatch_inbound(
    env: Envelope,
    _config: &AgentConfig,
    deps: &AgentDeps,
    out_tx: &OutboundTx,
    seq: &Arc<SeqCounter>,
    rate: &Arc<TokioMutex<CommandRateLimiter>>,
    idem: &Arc<TokioMutex<IdempotencyGuard>>,
    idle: &IdleClock,
    room_ctx: &mut Option<Arc<HandlerCtx>>,
    pending_room: &mut Option<String>,
    forward_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    match env.t {
        FrameType::RoomReady => {
            let room_id = env.room_id.clone();
            if room_id.is_empty() {
                return;
            }
            // The create_pair ack: we are listening, nobody joined yet.
            if env.code.as_deref() == Some("armed") {
                tracing::info!(event = "remote_listening", next_room_id = %room_id);
                return;
            }
            // A duplicate notification for the current room must not restart its
            // handshake or reset auth.
            if room_ctx.as_ref().is_some_and(|ctx| ctx.room_id == room_id) {
                tracing::debug!(event = "remote_duplicate_room_ready", room_id = %room_id);
                return;
            }
            // A controller joined. The relay keeps one room per code and the
            // newest join wins, so whatever room we had is already gone there —
            // drop it here too and handshake with the newcomer.
            if room_ctx.is_some() || pending_room.is_some() {
                drop_room(deps, room_ctx, pending_room, forward_task).await;
            }
            // Offer the handshake and mint (or reuse) the OTP shown on the desktop.
            let (host_pub, fp) = {
                let mut bound = deps.bound.lock().await;
                let Some(b) = bound.as_mut() else {
                    return;
                };
                // A new room needs its own handshake answer before any gate.
                b.controller_pub = None;
                // Reuse a still-live code (it may already be shown on the desktop
                // via reveal) instead of rotating a fresh one out from under the
                // user on every join; mint only when absent/expired.
                let now = Instant::now();
                b.ensure_otp(now);
                let otp = b.otp.clone();
                let otp_expires_unix = now_unix() + b.otp_remaining_secs(now);
                let attempts_left = b.otp_attempts_left;
                let run_id = b.run_id.clone();
                let _ = deps.app.emit(
                    "remote://controller-requested-session",
                    ControllerRequested {
                        run_id,
                        otp,
                        otp_expires_at: otp_expires_unix,
                        attempts_left,
                    },
                );
                (
                    crate::remote::pairing_hex(&b.keypair.public),
                    b.host_fingerprint.clone(),
                )
            };
            *pending_room = Some(room_id.clone());

            let offer = HandshakePayload::HsOffer {
                host_pub,
                host_fingerprint: fp,
            };
            if let Ok(json) = serde_json::to_vec(&offer) {
                use base64::Engine as _;
                let cipher = base64::engine::general_purpose::STANDARD.encode(json);
                let _ = out_tx.send(Envelope::data(
                    FrameType::Control,
                    &room_id,
                    cipher,
                    seq.next(),
                ));
            }
            tracing::info!(event = "remote_handshake_offered", room_id = %room_id);
        }

        FrameType::Control => {
            // Handshake answer from the controller (HsAnswer).
            // Once a room owns the authenticated controller slot, no later
            // handshake answer may mutate the bound session. In particular, a
            // queued answer from a just-revoked second room must not reset
            // `authenticated`, replace `controller_pub`, or steal pending_room.
            if should_ignore_handshake(
                room_ctx.as_ref().map(|ctx| ctx.room_id.as_str()),
                pending_room.as_deref(),
                &env.room_id,
            ) {
                tracing::debug!(
                    event = "remote_late_handshake_ignored",
                    active_room_id = ?room_ctx.as_ref().map(|ctx| ctx.room_id.as_str()),
                    room_id = %env.room_id
                );
                return;
            }
            let Some(cipher) = env.cipher.as_deref() else {
                return;
            };
            use base64::Engine as _;
            let Ok(json) = base64::engine::general_purpose::STANDARD.decode(cipher) else {
                return;
            };
            let Ok(HandshakePayload::HsAnswer { controller_pub }) =
                serde_json::from_slice::<HandshakePayload>(&json)
            else {
                return;
            };
            complete_handshake(env.room_id.clone(), controller_pub, deps, pending_room).await;
        }

        FrameType::Cmd => {
            // Two states:
            //  - authenticated: a live room_ctx exists → open + dispatch.
            //  - not yet authenticated: OTP gate the FIRST sealed frame.
            if let Some(ctx) = room_ctx.as_ref() {
                let Some(cipher) = env.cipher.as_deref() else {
                    return;
                };
                let plaintext = match ctx.session.open(cipher) {
                    Ok(pt) => pt,
                    Err(e) => {
                        tracing::debug!(event = "remote_cmd_open_failed", error = %e);
                        return;
                    }
                };
                let cmd: CmdPayload = match serde_json::from_slice(&plaintext) {
                    Ok(c) => c,
                    Err(_) => {
                        audit::audit(
                            &ctx.db,
                            None,
                            Some(&ctx.room_id),
                            None,
                            "unknown",
                            audit::RESULT_REJECTED,
                            Some("malformed"),
                        )
                        .await;
                        return;
                    }
                };
                handle(ctx, cmd).await;
                return;
            }
            // Not yet authenticated → this is the auth gate (first sealed
            // frame). It must belong to the room we are handshaking with: a late
            // frame from a replaced room would otherwise authenticate a dead
            // room, or burn an OTP attempt.
            let Some(room_id) = pending_room.clone().filter(|r| *r == env.room_id) else {
                tracing::debug!(event = "remote_cmd_not_pending_room", room_id = %env.room_id);
                return;
            };
            let Some(cipher) = env.cipher.as_deref() else {
                return;
            };
            try_authenticate_first_frame(
                room_id,
                cipher,
                deps,
                out_tx,
                seq,
                rate,
                idem,
                idle,
                room_ctx,
                forward_task,
            )
            .await;
            // Auth succeeded (room_ctx now set) → drop the stale `pending_room`
            // so subsequent commands take the fast authenticated path instead of
            // re-running the gate.
            if room_ctx.is_some() {
                *pending_room = None;
            }
        }

        FrameType::PeerLeft => {
            tracing::info!(event = "remote_peer_left", room_id = %env.room_id);
            // Only the current room matters; a late notice for a room we already
            // replaced must not drop the newer one.
            let current = room_ctx.as_ref().map(|c| c.room_id.as_str())
                == Some(env.room_id.as_str())
                || pending_room.as_deref() == Some(env.room_id.as_str());
            if current {
                drop_room(deps, room_ctx, pending_room, forward_task).await;
            }
        }

        FrameType::Error => {
            tracing::warn!(
                event = "remote_relay_error",
                code = env.code.as_deref().unwrap_or(""),
                message = env.message.as_deref().unwrap_or("")
            );
            // Our current room no longer exists on the relay: stop pretending.
            if env.code.as_deref() == Some("room_not_found") && !env.room_id.is_empty() {
                let current = room_ctx.as_ref().map(|c| c.room_id.as_str())
                    == Some(env.room_id.as_str())
                    || pending_room.as_deref() == Some(env.room_id.as_str());
                if current {
                    drop_room(deps, room_ctx, pending_room, forward_task).await;
                }
            }
        }

        _ => {
            tracing::debug!(event = "remote_ignored_inbound", t = ?env.t);
        }
    }
}

/// Capture the controller's ephemeral public key from the handshake answer and
/// remember the room as pending-auth. The E2E session key is NOT derived yet (it
/// depends on OTP vs session_secret); the actual `Session` is built at the OTP
/// gate when the first sealed frame arrives.
async fn complete_handshake(
    room_id: String,
    controller_pub_hex: String,
    deps: &AgentDeps,
    pending_room: &mut Option<String>,
) {
    let controller_pub = match crate::remote::pairing_unhex(&controller_pub_hex) {
        Some(b) if b.len() == 32 => b,
        _ => {
            tracing::warn!(event = "remote_handshake_bad_pubkey");
            return;
        }
    };
    {
        let mut bound = deps.bound.lock().await;
        let Some(b) = bound.as_mut() else {
            tracing::warn!(event = "remote_handshake_no_bound");
            return;
        };
        // Self-check our own fingerprint against what we published.
        let _ = host_fingerprint(&b.keypair.public);
        b.authenticated = false;
        b.controller_pub = Some(controller_pub);
    }
    *pending_room = Some(room_id.clone());
    // The relay routes as soon as the room exists; the host processes no command
    // and forwards nothing until the OTP/token gate opens the first sealed frame.
    tracing::info!(event = "remote_handshake_ready", room_id = %room_id);
}

/// The desktop's UI language for `session_token.host_locale`: `vi` or `en`
/// (the desktop's default when the setting was never saved).
async fn host_locale(db: &Db) -> String {
    let lang = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = 'language'")
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    normalize_locale(lang.as_deref()).to_string()
}

fn normalize_locale(lang: Option<&str>) -> &'static str {
    if lang.map(str::trim) == Some("vi") {
        "vi"
    } else {
        "en"
    }
}

/// Try to open the controller's first sealed frame with `session_secret` then
/// `otp`. On success: authenticate, mint + persist a session token, send it,
/// start the scoped forward loop, and dispatch the frame.
#[allow(clippy::too_many_arguments)]
async fn try_authenticate_first_frame(
    room_id: String,
    cipher: &str,
    deps: &AgentDeps,
    out_tx: &OutboundTx,
    seq: &Arc<SeqCounter>,
    rate: &Arc<TokioMutex<CommandRateLimiter>>,
    idem: &Arc<TokioMutex<IdempotencyGuard>>,
    idle: &IdleClock,
    room_ctx: &mut Option<Arc<HandlerCtx>>,
    forward_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    // Snapshot the fields we need to derive candidate keys (hold the lock only
    // briefly; open attempts are CPU-cheap).
    let (
        link_secret,
        otp,
        session_secret,
        keypair,
        controller_pub,
        run_id,
        otp_expired,
        attempts_left,
    ) = {
        let bound = deps.bound.lock().await;
        let Some(b) = bound.as_ref() else {
            return;
        };
        let Some(controller_pub) = b.controller_pub.clone() else {
            tracing::debug!(event = "remote_auth_no_controller_pub");
            return;
        };
        (
            b.link_secret.clone(),
            b.otp.clone(),
            b.session_secret.clone(),
            b.keypair.clone(),
            controller_pub,
            b.run_id.clone(),
            b.otp_expired(Instant::now()),
            b.otp_attempts_left,
        )
    };

    // Try the reconnect key (session_secret) first, then — when the owner has set
    // one — the master password, and finally the per-join OTP. Whichever `open`s
    // authenticates. Both peers feed byte-identical inputs to
    // `derive_effective_psk`, so a wrong secret simply yields a different key and
    // every open fails — there is no comparison oracle. The master password and
    // OTP share the `attempts_left` budget so brute force stays bounded.
    let try_open = |secret2: &str| -> Option<(Session, Vec<u8>)> {
        let psk = derive_effective_psk(&link_secret, secret2);
        let session = Session::new(&psk, &keypair, &controller_pub).ok()?;
        let pt = session.open(cipher).ok()?;
        Some((session, pt))
    };

    let master_password = crate::secrets::get_remote_master_password();
    let opened = try_open(&session_secret)
        .or_else(|| {
            if attempts_left == 0 {
                return None;
            }
            master_password.as_deref().and_then(try_open)
        })
        .or_else(|| {
            if otp_expired || attempts_left == 0 {
                None
            } else {
                try_open(&otp)
            }
        });

    let Some((session, plaintext)) = opened else {
        // Auth failed. Decrement attempts; if exhausted/expired, invalidate.
        let (left, run) = {
            let mut bound = deps.bound.lock().await;
            match bound.as_mut() {
                Some(b) => {
                    b.otp_attempts_left = b.otp_attempts_left.saturating_sub(1);
                    (b.otp_attempts_left, b.run_id.clone())
                }
                None => (0, String::new()),
            }
        };
        audit::audit(
            &deps.db,
            None,
            Some(&room_id),
            Some(&run),
            "authenticate",
            audit::RESULT_REJECTED,
            Some("bad_otp"),
        )
        .await;
        let reason = if left == 0 || otp_expired {
            "locked"
        } else {
            "bad_otp"
        };
        // Tell the Controller now. A token holder (signed out by the kill switch
        // or a password change) would otherwise retry forever, burning the OTP
        // budget every time; an OTP entry gets its verdict without the timeout.
        if let Ok(json) = serde_json::to_vec(&HandshakePayload::HsReject) {
            use base64::Engine as _;
            let cipher = base64::engine::general_purpose::STANDARD.encode(json);
            let _ = out_tx.send(Envelope::data(
                FrameType::Control,
                &room_id,
                cipher,
                seq.next(),
            ));
        }
        let _ = deps.app.emit(
            "remote://auth-failed",
            AuthFailed {
                run_id: run,
                attempts_left: left,
                reason: reason.to_string(),
            },
        );
        return;
    };

    // Authenticated. Build the session Arc, mark the bound session, mint a token.
    let session = Arc::new(session);
    let idle_expires = now_unix() + IDLE_TTL_SECS;
    idle.store(idle_expires, Ordering::SeqCst);

    let (token, rendezvous_code, cred) = {
        let mut bound = deps.bound.lock().await;
        let Some(b) = bound.as_mut() else {
            return;
        };
        b.authenticated = true;
        // Persist the session token credential (reconnect without OTP).
        let cred = crate::secrets::RemoteSession {
            run_id: b.run_id.clone(),
            rendezvous_code: b.rendezvous_code.clone(),
            session_secret: b.session_secret.clone(),
            host_pub: crate::remote::pairing_hex(&b.keypair.public),
            host_secret: crate::remote::pairing_hex(&b.keypair.secret),
            idle_expires_at: idle_expires,
            link_secret: b.link_secret.clone(),
        };
        // The opaque token is the session_secret (bearer for the controller); it
        // is only meaningful combined with the controller-held link_secret.
        (b.session_secret.clone(), b.rendezvous_code.clone(), cred)
    };
    // Persisted off the async workers (the Keychain is blocking I/O), and only
    // when the credential changed or its expiry moved by more than an hour —
    // a reconnect every few seconds must not rewrite the Keychain each time.
    let _ = tauri::async_runtime::spawn_blocking(move || {
        if session_needs_write(crate::secrets::get_remote_session().as_ref(), &cred) {
            let _ = crate::secrets::set_remote_session(&cred);
        }
    })
    .await;

    // Send the session token (sealed).
    let token_payload = StreamPayload::SessionToken {
        token,
        run_id: run_id.clone(),
        rendezvous_code,
        idle_expires_at: idle_expires,
        host_features: crate::remote::protocol::HOST_FEATURES
            .iter()
            .map(|f| f.to_string())
            .collect(),
        host_locale: Some(host_locale(&deps.db).await),
        host_version: Some(deps.app.package_info().version.to_string()),
    };
    if let Ok(json) = serde_json::to_vec(&token_payload) {
        let c = session.seal(&json);
        let _ = out_tx.send(Envelope::data(FrameType::Stream, &room_id, c, seq.next()));
    }
    // Also send an explicit auth result for the controller UI.
    let auth_payload = StreamPayload::AuthResult {
        ok: true,
        run_id: run_id.clone(),
        reason: None,
    };
    if let Ok(json) = serde_json::to_vec(&auth_payload) {
        let c = session.seal(&json);
        let _ = out_tx.send(Envelope::data(FrameType::Stream, &room_id, c, seq.next()));
    }

    deps.connected.store(true, Ordering::SeqCst);
    audit::audit(
        &deps.db,
        None,
        Some(&room_id),
        Some(&run_id),
        "authenticate",
        audit::RESULT_ACCEPTED,
        None,
    )
    .await;
    let _ = deps.app.emit(
        "remote://connection-authenticated",
        Authenticated {
            run_id: run_id.clone(),
        },
    );
    tracing::info!(event = "remote_room_authenticated", room_id = %room_id);

    // The first frame doubles as the capability advertisement. Parse it once here
    // so the forward loop starts in the right mode; it is dispatched as a normal
    // command at the end of this function.
    let first_cmd = serde_json::from_slice::<CmdPayload>(&plaintext).ok();
    let has_feature = |name: &str| {
        first_cmd
            .as_ref()
            .and_then(|c| c.client_features.as_ref())
            .is_some_and(|f| f.iter().any(|x| x == name))
    };
    let batch_output = has_feature(FEATURE_OUTPUT_BATCH);
    let stream_deltas = has_feature(crate::remote::protocol::FEATURE_STREAM_DELTAS);
    let multi_run = has_feature(FEATURE_MULTI_RUN);
    let data = has_feature(crate::remote::protocol::FEATURE_DATA);
    let push = has_feature(crate::remote::protocol::FEATURE_PUSH);
    let focus = has_feature(crate::remote::protocol::FEATURE_FOCUS);
    let pr = has_feature(crate::remote::protocol::FEATURE_PR);
    let run_actions = has_feature(crate::remote::protocol::FEATURE_RUN_ACTIONS);
    let handoff = has_feature(crate::remote::protocol::FEATURE_HANDOFF);
    let radar = has_feature(crate::remote::protocol::FEATURE_RADAR);
    let mentions = has_feature(crate::remote::protocol::FEATURE_MENTIONS);
    let slack = has_feature(crate::remote::protocol::FEATURE_SLACK);
    let slack_live = slack && has_feature(crate::remote::protocol::FEATURE_SLACK_LIVE);
    let processes = has_feature(crate::remote::protocol::FEATURE_PROCESSES);
    tracing::info!(
        event = "remote_client_features",
        room_id = %room_id,
        output_batch = batch_output,
        stream_deltas = stream_deltas,
        multi_run = multi_run,
        data = data,
        push = push,
        focus = focus,
        pr = pr,
        run_actions = run_actions,
        handoff = handoff,
        radar = radar,
        mentions = mentions,
        slack = slack,
        processes = processes,
    );
    // A phone that just authenticated is on screen (it reports otherwise with
    // `push_visibility`).
    {
        use tauri::Manager;
        if let Some(state) = deps.app.try_state::<crate::remote::RemoteState>() {
            state.push.controller_attached();
        }
    }

    // Start this connection from a clean slate: the linked run is open, nothing
    // else. A Controller that was browsing before a reconnect re-opens whatever
    // it wants, so carrying stale subscriptions over would only stream runs
    // nobody is looking at.
    {
        let mut subs = deps.subscriptions.lock().await;
        subs.clear();
        subs.insert(run_id.clone());
    }
    *deps.focus_run_id.lock().await = Some(run_id.clone());

    let ft = tokio::spawn(forward_loop(
        deps.bus.clone(),
        session.clone(),
        room_id.clone(),
        out_tx.clone(),
        seq.clone(),
        deps.db.clone(),
        crate::remote::forwarder::ForwardScope {
            subscriptions: deps.subscriptions.clone(),
            initial_run_id: run_id.clone(),
            multi_run,
            batch_output,
            stream_deltas,
            registry: deps.registry.clone(),
        },
    ));
    if let Some(old) = forward_task.replace(ft) {
        old.abort();
    }

    // Push the initial run list: every run for a run browser, just the linked
    // one for a legacy Controller.
    let list_filter = if multi_run {
        None
    } else {
        Some(run_id.as_str())
    };
    crate::remote::forwarder::send_run_list(
        &deps.db,
        &deps.registry,
        &session,
        &room_id,
        out_tx,
        seq,
        list_filter,
    )
    .await;

    // Push the initial engine/model/permission-mode snapshot so the controller's
    // composer mirrors the desktop from the first frame (no blank/default drift).
    {
        use tauri::Manager;
        if let Some(store) = deps.app.try_state::<crate::remote::RunMetaStore>() {
            crate::remote::forwarder::send_run_meta(
                &deps.app, &deps.db, &store, &session, &room_id, out_tx, seq, &run_id,
            )
            .await;
        }
    }

    // Push the initial subscription usage badges (Claude + Codex) so the
    // controller shows plan utilization from the first frame.
    crate::remote::forwarder::send_plan_usage(&deps.db, &session, &room_id, out_tx, seq, &run_id)
        .await;

    // The desktop's theme, so the controller matches its colors.
    crate::remote::forwarder::send_appearance(&deps.db, &session, &room_id, out_tx, seq).await;

    let ctx = Arc::new(HandlerCtx {
        app: deps.app.clone(),
        db: deps.db.clone(),
        registry: deps.registry.clone(),
        broker_approvals: deps.broker_approvals.clone(),
        session,
        room_id: room_id.clone(),
        initial_run_id: run_id.clone(),
        multi_run,
        subscriptions: deps.subscriptions.clone(),
        focus_run_id: deps.focus_run_id.clone(),
        out: out_tx.clone(),
        seq: seq.clone(),
        rate: rate.clone(),
        idem: idem.clone(),
        idle: idle.clone(),
        data,
        focus,
        push,
        pr,
        run_actions,
        handoff,
        radar,
        mentions,
        slack,
        slack_live,
        slack_view: Default::default(),
        processes,
        push_session_tag: crate::remote::push::session_tag(&session_secret),
        live_todos: Default::default(),
        live_lists: Default::default(),
        live_pr: Default::default(),
        live_my_prs: Default::default(),
        live_conductor: Default::default(),
        live_mentions: Default::default(),
        live_slack: Default::default(),
    });
    crate::remote::focus::start_live_todos(&ctx);
    crate::remote::live_lists::start_live_lists(&ctx);
    crate::remote::pr::start_live_pr_inbox(&ctx);
    // my_prs live-push is lazy: initialised on the first my_prs_list /
    // my_prs_refresh call so old clients that never send those actions never
    // receive unknown my_prs frames.
    crate::remote::mentions::start_live_mentions(&ctx);
    crate::remote::slack::start_live_slack(&ctx);
    *room_ctx = Some(ctx.clone());

    // Dispatch the first (already-decrypted) frame as a normal command.
    match first_cmd {
        Some(cmd) => handle(&ctx, cmd).await,
        None => {
            // The first frame may just be an empty auth ping; ignore parse errors.
            tracing::debug!(event = "remote_first_frame_not_cmd");
        }
    }
}

// ---- Tauri event payloads ----

#[derive(serde::Serialize, Clone)]
struct ControllerRequested {
    run_id: String,
    otp: String,
    otp_expires_at: u64,
    attempts_left: u8,
}

#[derive(serde::Serialize, Clone)]
struct Authenticated {
    run_id: String,
}

#[derive(serde::Serialize, Clone)]
struct AuthFailed {
    run_id: String,
    attempts_left: u8,
    reason: String,
}

#[derive(serde::Serialize, Clone)]
struct Disconnected {
    run_id: String,
}

#[cfg(test)]
mod tests {
    use super::{
        device_conflict_wait, jittered, login_listen_frame, normalize_locale, session_needs_write,
        should_ignore_handshake, DEVICE_CONFLICT_RETRY, SESSION_REWRITE_SLACK_SECS,
    };
    use crate::remote::protocol::FrameType;
    use std::time::Duration;

    #[test]
    fn backoff_jitter_stays_within_twenty_percent() {
        let base = Duration::from_secs(10);
        for _ in 0..200 {
            let d = jittered(base);
            assert!(
                d >= Duration::from_secs(8) && d <= Duration::from_secs(12),
                "{d:?}"
            );
        }
    }

    #[test]
    fn the_session_credential_is_rewritten_only_when_it_changes() {
        let cred = crate::secrets::RemoteSession {
            run_id: "r".into(),
            rendezvous_code: "rc".into(),
            session_secret: "s".into(),
            host_pub: "p".into(),
            host_secret: "k".into(),
            idle_expires_at: 1_000_000,
            link_secret: "l".into(),
        };
        assert!(session_needs_write(None, &cred));
        let mut later = cred.clone();
        later.idle_expires_at += SESSION_REWRITE_SLACK_SECS;
        assert!(
            !session_needs_write(Some(&cred), &later),
            "within the slack"
        );
        later.idle_expires_at += 1;
        assert!(
            session_needs_write(Some(&cred), &later),
            "expiry moved past the slack"
        );
        let mut other = cred.clone();
        other.session_secret = "s2".into();
        assert!(session_needs_write(Some(&cred), &other), "a new secret");
    }

    #[test]
    fn a_first_device_id_conflict_is_rechecked_before_it_is_reported() {
        // The relay drops a dead socket after 45 s: the recheck waits longer.
        let (wait, report) = device_conflict_wait(1);
        assert!(wait > Duration::from_secs(45) && !report);
        assert_eq!(device_conflict_wait(2), (DEVICE_CONFLICT_RETRY, true));
        assert_eq!(device_conflict_wait(7), (DEVICE_CONFLICT_RETRY, true));
    }

    #[test]
    fn host_locale_is_en_unless_the_desktop_is_vietnamese() {
        assert_eq!(normalize_locale(Some("vi")), "vi");
        assert_eq!(normalize_locale(Some("en")), "en");
        assert_eq!(normalize_locale(None), "en");
        assert_eq!(normalize_locale(Some("fr")), "en");
    }

    #[test]
    fn login_listen_follows_the_login_code() {
        assert!(login_listen_frame(None, None).is_none());
        assert!(login_listen_frame(Some("devdy-login-v1"), Some("devdy-login-v1")).is_none());

        let arm = login_listen_frame(None, Some("devdy-login-v1")).unwrap();
        assert_eq!(arm.t, FrameType::CreatePair);
        assert_eq!(arm.pair_code.as_deref(), Some("devdy-login-v1"));
        assert_eq!(arm.slot.as_deref(), Some("login"));

        // A renamed device re-listens on the same slot (create_pair replaces).
        let rename =
            login_listen_frame(Some("devdy-login-v1"), Some("devdy-login-v1/mini")).unwrap();
        assert_eq!(rename.t, FrameType::CreatePair);
        assert_eq!(rename.pair_code.as_deref(), Some("devdy-login-v1/mini"));

        let off = login_listen_frame(Some("devdy-login-v1/mini"), None).unwrap();
        assert_eq!(off.t, FrameType::Revoke);
        assert_eq!(off.slot.as_deref(), Some("login"));
    }

    #[test]
    fn late_or_unexpected_handshake_cannot_mutate_an_active_session() {
        assert!(should_ignore_handshake(
            Some("room-first"),
            Some("room-second"),
            "room-second"
        ));
        assert!(should_ignore_handshake(
            Some("room-first"),
            None,
            "room-first"
        ));
        assert!(should_ignore_handshake(
            None,
            Some("room-expected"),
            "room-stale"
        ));
        assert!(!should_ignore_handshake(
            None,
            Some("room-expected"),
            "room-expected"
        ));
    }
}

#[derive(serde::Serialize, Clone)]
struct SessionExpired {
    run_id: String,
}
