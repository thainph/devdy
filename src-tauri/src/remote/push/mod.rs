//! Web Push from the Host to the phone controller PWA
//! (`docs/remote-mobile-push-spec.md`).
//!
//! The Host is its own application server: it signs with a VAPID key kept in
//! the Keychain and POSTs encrypted, count-only messages straight to each
//! browser's push service — the relay is not involved. A dispatcher task, alive
//! while Remote Control runs, listens on the [`RemoteBus`], collapses bursts of
//! prompts / finished runs into one notification per device, and stays quiet
//! while a phone Controller is connected and on screen: what happens then is
//! held, dropped if the phone reports leaving (it saw it live), and sent only
//! if it is unclear the phone ever saw it (disconnected, gone quiet).
//!
//! With the `away_only` switch (on by default) the phone is also left alone
//! while the user is at the desktop ([`presence`]): finished / failed runs
//! were shown there, and a prompt is pushed only if it is still open once the
//! user leaves ([`coalesce::DeskGate`]). Focus reminders are skipped likewise.
//!
//! Quota alerts ([`quota_watch`]) are polled once a minute from the stored
//! plan numbers and go out on their own, like Focus reminders, but are held
//! back while the phone is on screen (it shows quota live) or the user is at
//! the desktop.
//!
//! Focus reminders ([`focus_reminder`]) take a separate path: the scheduler
//! hands over the notification it just showed on the desktop (already one per
//! tick, already worded in the app language) and it goes to every device with
//! the `focus` switch on, at once, while Remote Control is on. It is NOT held
//! back while the phone is on screen: the controller has no live view of
//! reminders, so the "it saw it live" reasoning does not hold and a held
//! reminder would be dropped unseen. Nor does it carry a `Topic`, so a queued
//! reminder is never replaced by a later push.

pub mod actions;
pub mod coalesce;
pub mod commands;
pub mod crypto;
pub mod presence;
pub mod quota_watch;
pub mod send;
pub mod store;

use crate::db::Db;
use crate::remote::{RemoteBus, RemoteRunEvent};
use coalesce::{
    compose, compose_focus, kind_of_done, suppressed, BurstCounts, Coalescer, DeskGate, Holder,
    PushEvents, PushKind, PushMessage, COALESCE_WINDOW,
};
use p256::SecretKey;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, Notify};

/// Per-request timeout towards a push service.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// Push runtime state, held in [`crate::remote::RemoteState`].
#[derive(Clone)]
pub struct PushHub {
    /// A phone Controller is connected.
    phone_connected: Arc<AtomicBool>,
    /// Whether the connected phone is on screen (`push_visibility`).
    /// Reset to true on every authentication: a freshly opened app is visible.
    visible: Arc<AtomicBool>,
    /// When the phone was last heard from (any command, incl. its visibility
    /// heartbeat) — "on screen" goes stale without it.
    last_heard: Arc<Mutex<Instant>>,
    /// Woken when the phone may have stopped looking, to hand out held bursts.
    release: Arc<Notify>,
    /// The phone itself reported leaving the screen: what is held was seen.
    left_screen: Arc<AtomicBool>,
    /// Only notify while the user is away from the desktop (setting, loaded
    /// when the dispatcher starts).
    away_only: Arc<AtomicBool>,
    client: reqwest::Client,
    task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Default for PushHub {
    fn default() -> Self {
        PushHub {
            phone_connected: Arc::new(AtomicBool::new(false)),
            visible: Arc::new(AtomicBool::new(true)),
            last_heard: Arc::new(Mutex::new(Instant::now())),
            release: Arc::new(Notify::new()),
            left_screen: Arc::new(AtomicBool::new(false)),
            away_only: Arc::new(AtomicBool::new(true)),
            client: reqwest::Client::builder()
                .timeout(SEND_TIMEOUT)
                // A push service never redirects; following one would undo
                // the endpoint vetting.
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default(),
            task: Arc::new(Mutex::new(None)),
        }
    }
}

/// While bursts are held, how often to re-check whether the phone has gone
/// quiet (no event announces that).
const HOLD_RECHECK: Duration = Duration::from_secs(15);

impl PushHub {
    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// The phone said something.
    pub fn touch(&self) {
        *self.last_heard.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    pub fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::SeqCst);
        self.touch();
        if !visible {
            self.left_screen.store(true, Ordering::SeqCst);
            self.release.notify_one();
        }
    }

    /// A Controller authenticated.
    pub fn controller_attached(&self) {
        self.phone_connected.store(true, Ordering::SeqCst);
        self.visible.store(true, Ordering::SeqCst);
        self.touch();
    }

    /// The Controller's room is gone.
    pub fn controller_detached(&self) {
        self.phone_connected.store(false, Ordering::SeqCst);
        self.release.notify_one();
    }

    /// Whether pushes are held back right now (a phone is open on screen).
    pub fn is_suppressed(&self) -> bool {
        let since = self
            .last_heard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed();
        suppressed(
            self.phone_connected.load(Ordering::SeqCst),
            self.visible.load(Ordering::SeqCst),
            since,
        )
    }

    pub fn set_away_only(&self, on: bool) {
        self.away_only.store(on, Ordering::SeqCst);
        // Switched off: a prompt waiting for the user to leave goes out now.
        if !on {
            self.release.notify_one();
        }
    }

    /// Whether the phone is left alone because the user is at the desktop.
    pub fn desktop_in_use(&self) -> bool {
        self.away_only.load(Ordering::SeqCst) && presence::desktop_in_use()
    }

    /// Consume a "left the screen" report.
    fn take_left_screen(&self) -> bool {
        self.left_screen.swap(false, Ordering::SeqCst)
    }

    /// Start the dispatcher (no-op if running). Runs alongside the relay agent.
    pub fn start(&self, db: Db, bus: RemoteBus) {
        let mut task = self.task.lock().unwrap_or_else(|e| e.into_inner());
        if task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let hub = self.clone();
        *task = Some(tokio::spawn(dispatch(hub, db, bus)));
    }

    pub fn stop(&self) {
        self.controller_detached();
        if let Some(t) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            t.abort();
        }
    }
}

/// The VAPID key, generated and stored in the Keychain on first use.
pub fn vapid_key() -> Result<SecretKey, String> {
    let b64 = crate::secrets::get_or_create_remote_vapid_key(|| {
        tracing::info!(event = "remote_push_vapid_generated");
        crypto::b64url(&crypto::generate_secret_key().to_bytes())
    })
    .map_err(|e| e.to_string())?;
    crypto::b64url_decode(&b64)
        .and_then(|b| SecretKey::from_slice(&b).ok())
        .ok_or_else(|| "stored VAPID key is unreadable".to_string())
}

/// The VAPID key only if one exists (the dispatcher never mints one: without
/// it there can be no subscription to send to).
fn existing_vapid_key() -> Option<SecretKey> {
    crate::secrets::get_remote_vapid_key()
        .and_then(|b64| crypto::b64url_decode(&b64))
        .and_then(|b| SecretKey::from_slice(&b).ok())
}

/// The public key a browser subscribes with (`applicationServerKey`).
pub fn vapid_public_key(key: &SecretKey) -> String {
    crypto::b64url(&crypto::public_bytes(&key.public_key()))
}

/// The VAPID `sub` claim for this Host.
pub async fn subject(db: &Db) -> String {
    let contact = crate::remote::get_setting(db, store::KEY_PUSH_CONTACT).await;
    let relay = crate::remote::get_setting(db, crate::remote::KEY_RELAY_URL).await;
    send::vapid_subject(contact.as_deref(), relay.as_deref())
}

/// A remote session's tag on the subscriptions it made: a hash of its
/// session secret (never the secret itself).
pub fn session_tag(session_secret: &str) -> String {
    use sha2::{Digest, Sha256};
    if session_secret.is_empty() {
        return String::new();
    }
    hex::encode(&Sha256::digest(session_secret.as_bytes())[..12])
}

/// Drop the devices a remote session subscribed (it was ended or kicked).
pub async fn forget_session(db: &Db, session_secret: &str) {
    let n = store::remove_session(db, &session_tag(session_secret)).await;
    if n > 0 {
        tracing::info!(event = "remote_push_session_devices_removed", count = n);
    }
}

/// Which bus events count, and as what.
fn kind_of(ev: &RemoteRunEvent) -> Option<PushKind> {
    match ev {
        RemoteRunEvent::PermissionRequest { .. } => Some(PushKind::Pending),
        RemoteRunEvent::Done { status, .. } => kind_of_done(status),
        _ => None,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(d) => tokio::time::sleep_until(tokio::time::Instant::from_std(d)).await,
        None => std::future::pending::<()>().await,
    }
}

/// Counts bus events into bursts and decides when they go out. Never does I/O
/// itself: sends are handed to [`flush_worker`], so a slow push service can
/// never make this receiver lag (and lose prompts / finished runs).
async fn dispatch(hub: PushHub, db: Db, bus: RemoteBus) {
    let mut rx = bus.subscribe();
    hub.away_only
        .store(store::away_only(&db).await, Ordering::SeqCst);
    let (tx, work) = mpsc::unbounded_channel::<(BurstCounts, Option<String>)>();
    // Ends by itself once `tx` is dropped with this task.
    tokio::spawn(flush_worker(hub.clone(), db.clone(), work));
    // Quota alerts: a look at the stored plan numbers once a tick, on its own
    // task (it reads the DB and sends), ending likewise with `quota_tx`.
    let (quota_tx, quota_ticks) = mpsc::unbounded_channel::<()>();
    tokio::spawn(quota_watch::run(hub.clone(), db, quota_ticks));
    let mut quota_tick = tokio::time::interval(quota_watch::TICK);
    quota_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut co = Coalescer::new(COALESCE_WINDOW);
    let mut holder = Holder::default();
    let mut desk = DeskGate::default();
    // Track whether the current coalescer burst came from one run (`Some(id)`)
    // or multiple (`None`). Used to include the run id in single-run pushes.
    let mut burst_run: Option<String> = None;
    // Kept across iterations: the bus is busy (every output line wakes this
    // loop), so a deadline recomputed each pass would never arrive.
    let mut recheck: Option<Instant> = None;
    loop {
        let due = co.deadline();
        if holder.is_holding() || desk.is_waiting() {
            recheck.get_or_insert_with(|| Instant::now() + HOLD_RECHECK);
        } else {
            recheck = None;
        }
        // Checked before every use of `holder`, so a held batch can never ride
        // out with a burst after the phone said it saw it.
        let settle = |holder: &mut Holder, desk: &mut DeskGate| {
            if hub.take_left_screen() {
                holder.discard();
                desk.forget();
            }
        };
        // Whether the user may have left the desktop since (a quiet moment,
        // not every bus event: the check asks the window server).
        let mut look_at_desk = false;
        let ready = tokio::select! {
            ev = rx.recv() => {
                match ev {
                    Ok(ev) => {
                        if let Some(kind) = kind_of(&ev) {
                            settle(&mut holder, &mut desk);
                            let ev_run = ev.run_id().to_string();
                            // On screen, the phone shows it live.
                            if hub.is_suppressed() {
                                holder.hold(kind);
                            } else {
                                // Track whether the burst is single-run. The
                                // deadline being None means this is the first
                                // event in a fresh burst.
                                if co.deadline().is_none() {
                                    burst_run = Some(ev_run);
                                } else {
                                    // A second run → multi-run; None signals that.
                                    if burst_run.as_deref() != Some(ev.run_id()) {
                                        burst_run = None;
                                    }
                                }
                                co.note(kind, Instant::now());
                            }
                        }
                    }
                    Err(RecvError::Lagged(n)) => {
                        tracing::warn!(event = "remote_push_bus_lagged", missed = n);
                    }
                    Err(RecvError::Closed) => break,
                }
                None
            }
            _ = sleep_until(due) => {
                settle(&mut holder, &mut desk);
                // Consume the run tracker when the burst closes. If it goes
                // into the holder (phone on screen), the run_id is lost: the
                // held counts may later merge with another burst. That path
                // opens the Inbox, which is fine.
                let suppressed = hub.is_suppressed();
                let run = burst_run.take();
                co.take_due(Instant::now())
                    .and_then(|counts| close_burst(&mut holder, counts, run, suppressed))
            }
            _ = hub.release.notified() => {
                settle(&mut holder, &mut desk);
                look_at_desk = true;
                holder.release(hub.is_suppressed()).map(|c| (c, None))
            }
            _ = quota_tick.tick() => {
                let _ = quota_tx.send(());
                None
            }
            _ = sleep_until(recheck) => {
                recheck = None;
                settle(&mut holder, &mut desk);
                look_at_desk = true;
                holder.release(hub.is_suppressed()).map(|c| (c, None))
            }
        };
        // A prompt answered at the desktop no longer waits for the user to leave.
        if desk.is_waiting()
            && (look_at_desk || ready.is_some())
            && crate::runs::permission::all_pending().is_empty()
        {
            desk.forget();
        }
        let ready = match ready {
            Some((counts, run)) => pass_desk(&mut desk, counts, run, hub.desktop_in_use()),
            None if look_at_desk && desk.is_waiting() && !hub.is_suppressed() => {
                desk.release(hub.desktop_in_use()).map(|c| (c, None))
            }
            None => None,
        };
        if let Some((counts, run)) = ready {
            let _ = tx.send((counts, run));
        }
    }
}

/// A due burst through the [`Holder`]: what to send now and the run it may
/// name. Held counts do not record their runs, so once any ride along the
/// burst is no longer known to be single-run (the push opens the Inbox).
fn close_burst(
    holder: &mut Holder,
    counts: BurstCounts,
    run: Option<String>,
    suppressed: bool,
) -> Option<(BurstCounts, Option<String>)> {
    let mixed = holder.is_holding();
    holder
        .on_due(counts, suppressed)
        .map(|c| (c, if mixed { None } else { run }))
}

/// A ready burst through the [`DeskGate`]: a prompt remembered from an
/// earlier burst (any run) merged in clears the single run likewise.
fn pass_desk(
    desk: &mut DeskGate,
    counts: BurstCounts,
    run: Option<String>,
    in_use: bool,
) -> Option<(BurstCounts, Option<String>)> {
    let mixed = desk.is_waiting();
    desk.pass(counts, in_use)
        .map(|c| (c, if mixed { None } else { run }))
}

async fn flush_worker(
    hub: PushHub,
    db: Db,
    mut work: mpsc::UnboundedReceiver<(BurstCounts, Option<String>)>,
) {
    while let Some((counts, run_id)) = work.recv().await {
        flush(&hub, &db, counts, run_id.as_deref()).await;
    }
}

/// Send one burst to every device that opted into what happened, all at once.
async fn flush(hub: &PushHub, db: &Db, counts: BurstCounts, single_run_id: Option<&str>) {
    let open_pending = crate::runs::permission::all_pending().len() as u32;
    send_all(hub, db, |events| {
        compose(counts, open_pending, events, single_run_id)
    })
    .await;
}

/// Send to every device what `pick` gives for its switches (combined with the
/// desktop's), all at once.
async fn send_all(hub: &PushHub, db: &Db, pick: impl Fn(PushEvents) -> Option<PushMessage>) {
    let Some(vapid) = existing_vapid_key() else {
        return;
    };
    // A row subscribed with another key can never verify: drop, not retry.
    store::remove_other_keys(db, &vapid_public_key(&vapid)).await;
    let subs = match store::list(db).await {
        Ok(s) if !s.is_empty() => s,
        _ => return,
    };
    let global = store::events(db).await;
    let subject = subject(db).await;
    let sends = subs.iter().filter_map(|sub| {
        let msg = pick(sub.events.and(global))?;
        let (vapid, subject) = (&vapid, &subject);
        Some(async move { send::deliver(db, hub.client(), vapid, subject, sub, &msg).await })
    });
    futures_util::future::join_all(sends).await;
}

/// Deliver a Focus reminder the scheduler just showed on the desktop (see the
/// module doc). Returns at once; the sends run on their own task so a slow
/// push service never delays the scheduler.
pub fn focus_reminder(
    app: &tauri::AppHandle,
    db: &Db,
    title: &str,
    body: &str,
    todo_id: Option<&str>,
) {
    use tauri::Manager;
    let msg = PushMessage::focus(title, body, todo_id);
    let (app, db) = (app.clone(), db.clone());
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<crate::remote::RemoteState>() else {
            return;
        };
        // Like run notifications: only while Remote Control is on.
        if !state.is_running().await {
            return;
        }
        // The user is at the desktop, where it was just shown.
        if state.push.desktop_in_use() {
            return;
        }
        send_all(&state.push, &db, |events| compose_focus(&msg, events)).await;
    });
}

/// Send the test notification to one device.
pub async fn send_test(hub: &PushHub, db: &Db, sub: &store::Subscription) -> send::Outcome {
    let vapid = match vapid_key() {
        Ok(k) => k,
        Err(e) => return send::Outcome::Failed(e),
    };
    let subject = subject(db).await;
    send::deliver(
        db,
        hub.client(),
        &vapid,
        &subject,
        sub,
        &PushMessage::test(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_phone_on_screen_holds_pushes_back() {
        let hub = PushHub::default();
        assert!(!hub.is_suppressed(), "nobody connected");
        hub.controller_attached();
        assert!(hub.is_suppressed(), "a phone just opened the app");
        hub.set_visible(false);
        assert!(!hub.is_suppressed(), "the phone went to the background");
        hub.set_visible(true);
        hub.controller_detached();
        assert!(!hub.is_suppressed(), "the phone disconnected");
    }

    #[tokio::test]
    async fn leaving_the_screen_wakes_the_dispatcher() {
        let hub = PushHub::default();
        hub.controller_attached();
        hub.set_visible(false);
        // A stored permit: the dispatcher sees it even if it was busy.
        tokio::time::timeout(Duration::from_millis(100), hub.release.notified())
            .await
            .unwrap();
        assert!(
            hub.take_left_screen(),
            "the phone said so: drop what it saw"
        );
        assert!(!hub.take_left_screen(), "consumed once");
        hub.controller_detached();
        tokio::time::timeout(Duration::from_millis(100), hub.release.notified())
            .await
            .unwrap();
        assert!(
            !hub.take_left_screen(),
            "a lost room is not proof it saw anything"
        );
    }

    #[test]
    fn a_single_run_is_named_only_when_nothing_else_merged_in() {
        let one = BurstCounts::one;
        let run = || Some("run-a".to_string());
        // Nothing held, nothing waiting: the burst's own run.
        let mut h = Holder::default();
        assert_eq!(
            close_burst(&mut h, one(PushKind::Done), run(), false),
            Some((one(PushKind::Done), run()))
        );
        // Still on screen: held, nothing sent.
        assert_eq!(close_burst(&mut h, one(PushKind::Done), run(), true), None);
        // Held counts (of whatever run) ride along: no single run any more.
        let sent = close_burst(&mut h, one(PushKind::Failed), run(), false).unwrap();
        assert_eq!(
            sent,
            (
                BurstCounts {
                    new_pending: 0,
                    done: 1,
                    failed: 1
                },
                None
            )
        );
        // An event held while the phone looked, then a burst of another run.
        h.hold(PushKind::Pending);
        assert_eq!(
            close_burst(&mut h, one(PushKind::Done), run(), false)
                .unwrap()
                .1,
            None
        );

        let mut d = DeskGate::default();
        assert_eq!(
            pass_desk(&mut d, one(PushKind::Done), run(), false),
            Some((one(PushKind::Done), run()))
        );
        // A prompt remembered at the desk (another burst, any run) merges in.
        assert_eq!(
            pass_desk(&mut d, one(PushKind::Pending), Some("run-b".into()), true),
            None
        );
        let sent = pass_desk(&mut d, one(PushKind::Done), run(), false).unwrap();
        assert_eq!(
            sent,
            (
                BurstCounts {
                    new_pending: 1,
                    done: 1,
                    failed: 0
                },
                None
            )
        );
        // Handed out once: the next burst names its run again.
        assert_eq!(
            pass_desk(&mut d, one(PushKind::Done), run(), false)
                .unwrap()
                .1,
            run()
        );
    }

    #[test]
    fn session_tags_hash_the_secret() {
        let t = session_tag("secret-1");
        assert_eq!(t.len(), 24);
        assert!(!t.contains("secret"));
        assert_eq!(t, session_tag("secret-1"));
        assert_ne!(t, session_tag("secret-2"));
        assert_eq!(session_tag(""), "");
    }

    #[test]
    fn prompts_and_finished_runs_count_but_nothing_else() {
        let req = RemoteRunEvent::PermissionRequest {
            run_id: "r".into(),
            request_id: "q".into(),
            tool: "Bash".into(),
            input: serde_json::Value::Null,
            cwd: None,
            once_only: true,
        };
        assert_eq!(kind_of(&req), Some(PushKind::Pending));
        let done = |status: &str| RemoteRunEvent::Done {
            run_id: "r".into(),
            status: status.into(),
        };
        assert_eq!(kind_of(&done("done")), Some(PushKind::Done));
        assert_eq!(kind_of(&done("failed")), Some(PushKind::Failed));
        assert_eq!(kind_of(&done("cancelled")), None);
        let out = RemoteRunEvent::Output {
            run_id: "r".into(),
            line: "x".into(),
            is_stderr: false,
        };
        assert_eq!(kind_of(&out), None);
        let resolved = RemoteRunEvent::PermissionResolved {
            run_id: "r".into(),
            request_id: "q".into(),
        };
        assert_eq!(kind_of(&resolved), None);
    }
}
