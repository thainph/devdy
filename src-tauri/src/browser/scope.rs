//! Pure CDP connection scoping. No transport or browser lifetime management lives here.
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const GATEWAY_ID: u64 = 1 << 40;
const BUFFER_LIMIT: usize = 256;
const TIMEOUT: Duration = Duration::from_secs(10);

/// Live scoping settings shared by every gateway connection, updated in place
/// when `browser_tab_isolation` / `browser_steal_focus` change (settings page,
/// device sync, backup import). `steal_focus` is read on every decision; a
/// connection whose isolation mode no longer matches is closed (playwright
/// reconnects under the new mode) instead of switching mid-stream.
#[derive(Debug)]
pub struct ScopeConfig {
    isolation: AtomicBool,
    steal_focus: AtomicBool,
}

impl Default for ScopeConfig {
    fn default() -> Self {
        Self::new(true, false)
    }
}

impl ScopeConfig {
    pub fn new(isolation: bool, steal_focus: bool) -> Self {
        Self {
            isolation: AtomicBool::new(isolation),
            steal_focus: AtomicBool::new(steal_focus),
        }
    }
    pub fn isolation(&self) -> bool {
        self.isolation.load(Ordering::SeqCst)
    }
    pub fn steal_focus(&self) -> bool {
        self.steal_focus.load(Ordering::SeqCst)
    }
    /// Returns whether the value changed.
    pub fn set_isolation(&self, on: bool) -> bool {
        self.isolation.swap(on, Ordering::SeqCst) != on
    }
    pub fn set_steal_focus(&self, on: bool) {
        self.steal_focus.store(on, Ordering::SeqCst);
    }
}

pub trait Ownership {
    fn owner(&self, target_id: &str) -> Option<String>;
    fn claim(&mut self, target_id: &str, run_id: &str);
    /// Claim a popup for `run_id` without making it the run's most recent tab:
    /// it inherits the opener's activity, so a reconnect still lands on the
    /// tab the run last used.
    fn claim_popup(&mut self, target_id: &str, run_id: &str, opener_id: &str);
    fn release(&mut self, target_id: &str);
    fn touch(&mut self, target_id: &str, now: Instant);
    fn owned_by_recent_first(&self, run_id: &str) -> Vec<String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    ToClient(Value),
    ToUpstream(Value),
    CloseClient(String),
}

struct Session {
    target: String,
    parent: Option<String>,
}

struct Recovery {
    response: Value,
    started: Instant,
    command: Option<u64>,
}

struct Request {
    method: String,
    context: Option<String>,
    target: Option<String>,
}

pub struct Scope {
    run_id: String,
    cfg: Arc<ScopeConfig>,
    /// Isolation mode this connection started in (see [`ScopeConfig`]).
    isolation: bool,
    /// Every session forwarded to the client, until its detach. Membership is
    /// what makes a session visible: ownership may be released (tab GC, run
    /// deletion, the manager seeing the target die) before Chrome's
    /// `detachedFromTarget` reaches this connection, and that detach must
    /// still be delivered.
    sessions: HashMap<String, Session>,
    pending_create: HashMap<u64, Instant>,
    requests: HashMap<u64, Request>,
    /// Browser-level `Target.attachToTarget` requests in flight, per target: a
    /// second root session for a target is forwarded only when the client
    /// asked for it.
    client_attaches: HashMap<String, usize>,
    /// Frames of visible sessions (frameId → session), for download events.
    frames: HashMap<String, String>,
    /// Downloads started in this run's frames (guid).
    downloads: HashSet<String>,
    /// Windows of this run's targets (from `Browser.getWindowForTarget`),
    /// the only ones whose bounds it may read or set.
    windows: HashSet<u64>,
    /// `Browser.getWindowForTarget` requests in flight (session, id).
    window_requests: HashSet<(String, u64)>,
    initial: Option<(u64, Instant)>,
    initialized: bool,
    buffer: Vec<Value>,
    contexts: HashSet<String>,
    recovery: HashMap<String, Recovery>,
    next_id: u64,
    closed: bool,
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn reply(frame: &Value, result: Value) -> Value {
    let mut response = json!({"id": frame["id"], "result": result});
    if let Some(session) = frame.get("sessionId") {
        response["sessionId"] = session.clone();
    }
    response
}

fn error(frame: &Value, message: &str) -> Action {
    let mut response = reply(frame, Value::Null);
    response.as_object_mut().unwrap().remove("result");
    response["error"] = json!({"code": -32000, "message": message});
    Action::ToClient(response)
}

const DENIED: &str = "denied by Devdy Browser";
const UNKNOWN_SESSION: &str = "session not found";

/// Target lifecycle events that name a target (`targetInfo.targetId` or
/// `targetId`) and must never reveal a foreign one.
fn is_target_lifecycle(method: &str) -> bool {
    matches!(
        method,
        "Target.targetCreated"
            | "Target.targetInfoChanged"
            | "Target.targetDestroyed"
            | "Target.targetCrashed"
    )
}

fn event_target(params: &Value) -> &str {
    params["targetInfo"]["targetId"]
        .as_str()
        .or_else(|| params["targetId"].as_str())
        .unwrap_or("")
}

impl Scope {
    pub fn new(run_id: String, cfg: Arc<ScopeConfig>) -> Self {
        let isolation = cfg.isolation();
        Self {
            run_id,
            cfg,
            isolation,
            sessions: HashMap::new(),
            pending_create: HashMap::new(),
            requests: HashMap::new(),
            client_attaches: HashMap::new(),
            frames: HashMap::new(),
            downloads: HashSet::new(),
            windows: HashSet::new(),
            window_requests: HashSet::new(),
            initial: None,
            initialized: false,
            buffer: Vec::new(),
            contexts: HashSet::new(),
            recovery: HashMap::new(),
            next_id: GATEWAY_ID,
            closed: false,
        }
    }

    fn owned(&self, own: &dyn Ownership, target: &str) -> bool {
        own.owner(target).as_deref() == Some(self.run_id.as_str())
    }

    /// A session this connection forwarded and that has not detached yet.
    fn visible(&self, session: &str) -> bool {
        self.sessions.contains_key(session)
    }

    /// A target one of this connection's sessions is attached to.
    fn known_target(&self, target: &str) -> bool {
        self.sessions.values().any(|s| s.target == target)
    }

    fn command(&mut self, method: &str, params: Value, session: Option<&str>) -> Value {
        let mut frame = json!({"id": self.next_id, "method": method, "params": params});
        self.next_id += 1;
        if let Some(session) = session {
            frame["sessionId"] = json!(session);
        }
        frame
    }

    /// Resume (if waiting) and detach an attach the client must not see.
    fn hide(&mut self, frame: &Value) -> Vec<Action> {
        let params = &frame["params"];
        let session = string(params, "sessionId");
        let mut out = Vec::new();
        if params["waitingForDebugger"] == true {
            out.push(Action::ToUpstream(self.command(
                "Runtime.runIfWaitingForDebugger",
                json!({}),
                Some(session),
            )));
        }
        out.push(Action::ToUpstream(self.command(
            "Target.detachFromTarget",
            json!({"sessionId": session}),
            frame["sessionId"].as_str(),
        )));
        out
    }

    fn stop_with(&mut self, reason: &str) -> Vec<Action> {
        let mut out = Vec::new();
        for frame in std::mem::take(&mut self.buffer) {
            if frame["method"] == "Target.attachedToTarget" {
                out.extend(self.hide(&frame));
            }
        }
        self.closed = true;
        out.push(Action::CloseClient(reason.into()));
        out
    }

    fn stop(&mut self) -> Vec<Action> {
        self.stop_with("Devdy Browser scope could not resolve targets")
    }

    /// The isolation setting changed since this connection opened: close it
    /// (resuming anything held) so the client reconnects under the new mode.
    fn switched(&mut self) -> Option<Vec<Action>> {
        if self.closed || self.cfg.isolation() == self.isolation {
            return None;
        }
        Some(self.stop_with("Devdy Browser isolation setting changed"))
    }

    fn buffer(&mut self, frame: Value) -> Vec<Action> {
        if self.buffer.len() == BUFFER_LIMIT {
            let mut out = if frame["method"] == "Target.attachedToTarget" {
                self.hide(&frame)
            } else {
                Vec::new()
            };
            out.extend(self.stop());
            return out;
        }
        self.buffer.push(frame);
        Vec::new()
    }

    /// Browser-level allowlist (plan §4.3 rule 7).
    fn browser_allowed(&self, method: &str, params: &Value, own: &dyn Ownership) -> bool {
        match method {
            // `setDownloadBehavior` without a browserContextId changes the
            // default context, i.e. downloads of every tab in the shared
            // browser (other runs', the user's) — shared identity, documented
            // in the plan; download events stay scoped (see `on_upstream`).
            "Browser.getVersion"
            | "Target.setAutoAttach"
            | "Target.getTargets"
            | "Target.getTargetInfo"
            | "Target.createTarget"
            | "Target.createBrowserContext"
            | "Browser.setDownloadBehavior"
            | "Browser.grantPermissions"
            | "Browser.resetPermissions"
            | "Storage.setCookies"
            | "Storage.getCookies" => true,
            "Browser.cancelDownload" => self.downloads.contains(string(params, "guid")),
            "Target.disposeBrowserContext" => {
                self.contexts.contains(string(params, "browserContextId"))
            }
            "Target.closeTarget" | "Target.attachToTarget" | "Target.activateTarget" => {
                self.owned(own, string(params, "targetId"))
            }
            _ => false,
        }
    }

    /// Commands on a visible session. Page-level domains pass; the `Target`,
    /// `Browser` and browser-wide data-clearing commands Chrome also accepts on
    /// a session are held to the same limits as at browser level (no target
    /// discovery, no browser targets, no new contexts or targets).
    fn session_allowed(&self, method: &str, params: &Value, own: &dyn Ownership) -> bool {
        match method {
            "Target.setAutoAttach" | "Target.detachFromTarget" | "Target.getTargetInfo" => true,
            "Target.closeTarget" | "Target.attachToTarget" | "Target.activateTarget" => {
                self.owned(own, string(params, "targetId"))
            }
            m if m.starts_with("Target.") => false,
            // What playwright sends on page sessions: window bounds (viewport /
            // resize) and the same shared-identity helpers as at browser level.
            "Browser.getWindowBounds" | "Browser.setWindowBounds" => params["windowId"]
                .as_u64()
                .is_some_and(|w| self.windows.contains(&w)),
            "Browser.cancelDownload" => self.downloads.contains(string(params, "guid")),
            "Browser.getVersion"
            | "Browser.getWindowForTarget"
            | "Browser.setDownloadBehavior"
            | "Browser.grantPermissions"
            | "Browser.resetPermissions" => true,
            m if m.starts_with("Browser.") => false,
            "Network.clearBrowserCookies" | "Network.clearBrowserCache" => false,
            m if m.starts_with("Storage.clear") => false,
            _ => true,
        }
    }

    pub fn on_client(
        &mut self,
        mut frame: Value,
        own: &mut dyn Ownership,
        now: Instant,
    ) -> Vec<Action> {
        if let Some(out) = self.switched() {
            return out;
        }
        if !self.isolation {
            return vec![Action::ToUpstream(frame)];
        }
        if self.closed {
            return Vec::new();
        }
        let Some(id) = frame["id"].as_u64().filter(|id| *id < GATEWAY_ID) else {
            return self.stop();
        };
        if !frame.is_object()
            || frame.get("params").is_some_and(|p| !p.is_object())
            || frame.get("sessionId").is_some_and(|s| !s.is_string())
        {
            return self.stop();
        }
        let method = string(&frame, "method").to_owned();
        let params = &frame["params"];
        let session = frame["sessionId"].as_str();
        if let Some(session) = session {
            if !self.visible(session) {
                // Never silently dropped: the client would wait forever.
                return vec![error(&frame, UNKNOWN_SESSION)];
            }
        }
        let target_ok =
            params.get("targetId").is_none() || self.owned(own, string(params, "targetId"));
        let context_ok = params.get("browserContextId").is_none()
            || self.contexts.contains(string(params, "browserContextId"));
        let detach_ok =
            method != "Target.detachFromTarget" || self.visible(string(params, "sessionId"));
        let allowed = match session {
            Some(_) => self.session_allowed(&method, params, own),
            None => self.browser_allowed(&method, params, own),
        };
        if !allowed || !target_ok || !context_ok || !detach_ok {
            return vec![error(&frame, DENIED)];
        }
        if let Some(session) = session {
            if method == "Page.navigate"
                || method.starts_with("Input.")
                || method == "Page.bringToFront"
            {
                let mut root = session;
                while let Some(parent) = self.sessions[root].parent.as_deref() {
                    root = parent;
                }
                own.touch(&self.sessions[root].target, now);
            }
        }
        if let (Some(session), "Browser.getWindowForTarget") = (session, method.as_str()) {
            // Its target is this run's (visible session, owned targetId).
            self.window_requests.insert((session.to_owned(), id));
        }
        let steal_focus = self.cfg.steal_focus();
        if method == "Page.bringToFront" && !steal_focus {
            return vec![Action::ToClient(reply(&frame, json!({})))];
        }
        if session.is_none() {
            if self.requests.contains_key(&id) {
                return self.stop();
            }
            let target = params["targetId"].as_str().map(str::to_owned);
            if method == "Target.attachToTarget" {
                if let Some(target) = &target {
                    *self.client_attaches.entry(target.clone()).or_default() += 1;
                }
            }
            self.requests.insert(
                id,
                Request {
                    method: method.clone(),
                    context: params["browserContextId"].as_str().map(str::to_owned),
                    target,
                },
            );
            if method == "Target.createTarget" {
                self.pending_create.insert(id, now);
                if !steal_focus {
                    frame["params"]["background"] = json!(true);
                }
            }
            if method == "Target.setAutoAttach" && !self.initialized && self.initial.is_none() {
                self.initial = Some((id, now));
            }
        }
        vec![Action::ToUpstream(frame)]
    }

    fn remove_session(&mut self, session: &str) {
        let children: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, entry)| entry.parent.as_deref() == Some(session))
            .map(|(id, _)| id.clone())
            .collect();
        for child in children {
            self.remove_session(&child);
        }
        self.sessions.remove(session);
        self.frames.retain(|_, owner| owner != session);
        self.window_requests.retain(|(owner, _)| owner != session);
    }

    fn take_client_attach(&mut self, target: &str) -> bool {
        match self.client_attaches.get_mut(target) {
            Some(n) => {
                *n -= 1;
                if *n == 0 {
                    self.client_attaches.remove(target);
                }
                true
            }
            None => false,
        }
    }

    fn filter_targets(&self, frame: &mut Value, own: &dyn Ownership) {
        if let Some(targets) = frame
            .get_mut("result")
            .and_then(|r| r.get_mut("targetInfos"))
            .and_then(Value::as_array_mut)
        {
            targets.retain(|info| {
                info["type"] == "browser" || self.owned(own, string(info, "targetId"))
            });
        }
    }

    fn flush(&mut self, own: &mut dyn Ownership, now: Instant) -> Vec<Action> {
        let mut frames = std::mem::take(&mut self.buffer);
        let recent = own.owned_by_recent_first(&self.run_id);
        frames.sort_by_key(|frame| {
            recent
                .iter()
                .position(|target| frame["params"]["targetInfo"]["targetId"] == *target)
                .unwrap_or(usize::MAX)
        });
        let mut out = Vec::new();
        for frame in frames {
            out.extend(self.on_upstream(frame, own, now));
        }
        out
    }

    /// Remember the frames of a visible session (download events name a frame).
    fn track_frames(&mut self, session: &str, method: &str, params: &Value) {
        match method {
            "Page.frameAttached" => {
                self.frames
                    .insert(string(params, "frameId").to_owned(), session.to_owned());
            }
            "Page.frameNavigated" => {
                self.frames.insert(
                    string(&params["frame"], "id").to_owned(),
                    session.to_owned(),
                );
            }
            "Page.frameDetached" => {
                self.frames.remove(string(params, "frameId"));
            }
            _ => {}
        }
    }

    /// Browser-level download events go to every connection that enabled
    /// them; forward only downloads started by this run's frames.
    fn download_visible(&mut self, method: &str, params: &Value) -> bool {
        let guid = string(params, "guid").to_owned();
        match method {
            "Browser.downloadWillBegin" => {
                let frame = string(params, "frameId");
                let ours = !frame.is_empty()
                    && (self.frames.contains_key(frame) || self.known_target(frame));
                if ours {
                    self.downloads.insert(guid);
                }
                ours
            }
            _ => {
                let ours = self.downloads.contains(&guid);
                if ours && matches!(string(params, "state"), "completed" | "canceled") {
                    self.downloads.remove(&guid);
                }
                ours
            }
        }
    }

    pub fn on_upstream(
        &mut self,
        mut frame: Value,
        own: &mut dyn Ownership,
        now: Instant,
    ) -> Vec<Action> {
        if let Some(out) = self.switched() {
            return out;
        }
        if !self.isolation {
            return vec![Action::ToClient(frame)];
        }
        if self.closed {
            return Vec::new();
        }
        if let Some(id) = frame["id"].as_u64().filter(|id| *id >= GATEWAY_ID) {
            if frame.get("error").is_some() {
                let target = self
                    .recovery
                    .iter()
                    .find(|(_, recovery)| recovery.command == Some(id))
                    .map(|(target, _)| target.clone());
                if let Some(target) = target {
                    let recovery = self.recovery.remove(&target).unwrap();
                    return vec![error(&recovery.response, "target closed")];
                }
            }
            return Vec::new();
        }
        let method = string(&frame, "method").to_owned();
        // Session routing also applies to lifecycle events: an unknown session
        // cannot mutate the shared ownership registry.
        if let Some(parent) = frame["sessionId"].as_str() {
            if !self.visible(parent) {
                if self.buffer.iter().any(|f| {
                    f["method"] == "Target.attachedToTarget" && f["params"]["sessionId"] == parent
                }) {
                    return self.buffer(frame);
                }
                return Vec::new();
            }
        }
        // Only reachable if Chrome reports target discovery to this connection
        // (`setDiscoverTargets` is denied everywhere): kept so a destroyed
        // target still fails a pending recovery and drops its sessions.
        if method == "Target.targetDestroyed" {
            let target = string(&frame["params"], "targetId").to_owned();
            let visible = self.known_target(&target) || self.owned(own, &target);
            own.release(&target);
            let sessions: Vec<_> = self
                .sessions
                .iter()
                .filter(|(_, s)| s.target == target)
                .map(|(id, _)| id.clone())
                .collect();
            for session in sessions {
                self.remove_session(&session);
            }
            self.buffer
                .retain(|f| f["params"]["targetInfo"]["targetId"] != target);
            let mut out = Vec::new();
            if let Some(recovery) = self.recovery.remove(&target) {
                out.push(error(&recovery.response, "target closed"));
            }
            if visible {
                out.push(Action::ToClient(frame));
            }
            return out;
        }
        if method == "Target.attachedToTarget" {
            let params = &frame["params"];
            let info = &params["targetInfo"];
            let target = string(info, "targetId").to_owned();
            let session = string(params, "sessionId").to_owned();
            let parent = frame["sessionId"].as_str().map(str::to_owned);
            if parent.is_none() {
                if !matches!(string(info, "type"), "page" | "tab") {
                    return self.hide(&frame);
                }
                if self.initial.is_some() {
                    return self.buffer(frame);
                }
                let opener = string(info, "openerId");
                if own.owner(&target).is_none() && self.owned(own, opener) {
                    own.claim_popup(&target, &self.run_id, opener);
                }
                if !self.owned(own, &target) {
                    if own.owner(&target).is_none() && !self.pending_create.is_empty() {
                        return self.buffer(frame);
                    }
                    return self.hide(&frame);
                }
                // A second root session for a target the client already sees
                // (e.g. late recovery's own attach racing an auto-attach) is
                // forwarded only when the client asked for it.
                let requested = self.take_client_attach(&target);
                if !requested
                    && self
                        .sessions
                        .values()
                        .any(|s| s.parent.is_none() && s.target == target)
                {
                    return self.hide(&frame);
                }
            } else if matches!(string(info, "type"), "browser" | "page" | "tab")
                && !self.owned(own, &target)
            {
                // Children are workers / iframes of a visible page; a page,
                // tab or the browser itself reached through a session is not.
                return self.hide(&frame);
            }
            if session.is_empty() || self.sessions.contains_key(&session) {
                return self.stop();
            }
            self.sessions.insert(
                session,
                Session {
                    target: target.clone(),
                    parent,
                },
            );
            let mut out = vec![Action::ToClient(frame)];
            if let Some(recovery) = self.recovery.remove(&target) {
                out.push(Action::ToClient(recovery.response));
            }
            return out;
        }
        if method == "Target.detachedFromTarget" {
            let session = string(&frame["params"], "sessionId");
            let visible = self.visible(session);
            self.remove_session(session);
            self.buffer
                .retain(|f| f["params"]["sessionId"] != session && f["sessionId"] != session);
            return if visible {
                vec![Action::ToClient(frame)]
            } else {
                Vec::new()
            };
        }
        if is_target_lifecycle(&method) {
            let target = event_target(&frame["params"]);
            if !self.owned(own, target) && !self.known_target(target) {
                return Vec::new();
            }
        }
        if let Some(session) = frame["sessionId"].as_str().map(str::to_owned) {
            self.track_frames(&session, &method, &frame["params"]);
            if let Some(id) = frame["id"].as_u64() {
                if self.window_requests.remove(&(session.clone(), id)) {
                    if let Some(window) = frame["result"]["windowId"].as_u64() {
                        self.windows.insert(window);
                    }
                }
            }
            return vec![Action::ToClient(frame)];
        }
        if let Some(id) = frame["id"].as_u64() {
            let Some(request) = self.requests.remove(&id) else {
                return Vec::new();
            };
            if self.initial.map(|(initial, _)| initial) == Some(id) {
                self.initial = None;
                self.initialized = true;
                let mut out = self.flush(own, now);
                if !self.closed {
                    out.push(Action::ToClient(frame));
                }
                return out;
            }
            if request.method == "Target.attachToTarget" && frame.get("error").is_some() {
                if let Some(target) = &request.target {
                    self.take_client_attach(target);
                }
            }
            if request.method == "Target.createTarget" {
                self.pending_create.remove(&id);
                let target = frame["result"]["targetId"].as_str().map(str::to_owned);
                if frame.get("error").is_none() && target.as_deref().is_none_or(str::is_empty) {
                    return self.stop();
                }
                if let Some(target) = &target {
                    if own.owner(target).is_some() && !self.owned(own, target) {
                        return self.stop();
                    }
                    own.claim(target, &self.run_id);
                }
                let mut out = self.flush(own, now);
                if self.closed {
                    return out;
                }
                if let Some(target) = target {
                    if !self
                        .sessions
                        .values()
                        .any(|session| session.parent.is_none() && session.target == target)
                    {
                        if self.recovery.contains_key(&target) {
                            out.extend(self.stop());
                            return out;
                        }
                        // A create may overlap the initial burst. Its attach is
                        // already queued, so preserve re-adoption order and avoid
                        // opening a duplicate session while that burst is held.
                        if self.buffer.iter().any(|f| {
                            f["method"] == "Target.attachedToTarget"
                                && f.get("sessionId").is_none()
                                && f["params"]["targetInfo"]["targetId"] == target
                        }) {
                            self.recovery.insert(
                                target,
                                Recovery {
                                    response: frame,
                                    started: now,
                                    command: None,
                                },
                            );
                            return out;
                        }
                        let command = self.command(
                            "Target.attachToTarget",
                            json!({"targetId": target, "flatten": true}),
                            None,
                        );
                        self.recovery.insert(
                            target,
                            Recovery {
                                response: frame,
                                started: now,
                                command: command["id"].as_u64(),
                            },
                        );
                        out.push(Action::ToUpstream(command));
                        return out;
                    }
                }
                out.push(Action::ToClient(frame));
                return out;
            }
            if request.method == "Target.getTargets" {
                self.filter_targets(&mut frame, own);
            }
            if request.method == "Target.createBrowserContext" {
                if let Some(context) = frame["result"]["browserContextId"].as_str() {
                    self.contexts.insert(context.into());
                }
            }
            if request.method == "Target.disposeBrowserContext" && frame.get("error").is_none() {
                if let Some(context) = request.context {
                    self.contexts.remove(&context);
                }
            }
            return vec![Action::ToClient(frame)];
        }
        if method.starts_with("Target.") {
            let target = event_target(&frame["params"]);
            if !self.owned(own, target) && !self.known_target(target) {
                return Vec::new();
            }
        }
        if (method == "Browser.downloadWillBegin" || method == "Browser.downloadProgress")
            && !self.download_visible(&method, &frame["params"])
        {
            return Vec::new();
        }
        vec![Action::ToClient(frame)]
    }

    pub fn on_tick(&mut self, _own: &mut dyn Ownership, now: Instant) -> Vec<Action> {
        if let Some(out) = self.switched() {
            return out;
        }
        if !self.isolation || self.closed {
            return Vec::new();
        }
        if self
            .pending_create
            .values()
            .chain(self.initial.as_ref().map(|(_, started)| started))
            .chain(self.recovery.values().map(|r| &r.started))
            .any(|started| now.saturating_duration_since(*started) >= TIMEOUT)
        {
            return self.stop();
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Registry(HashMap<String, (String, Option<Instant>)>);
    impl Ownership for Registry {
        fn owner(&self, target: &str) -> Option<String> {
            self.0.get(target).map(|v| v.0.clone())
        }
        fn claim(&mut self, target: &str, run: &str) {
            self.0.entry(target.into()).or_insert((run.into(), None));
        }
        fn claim_popup(&mut self, target: &str, run: &str, opener: &str) {
            let at = self.0.get(opener).and_then(|v| v.1);
            self.0.entry(target.into()).or_insert((run.into(), at));
        }
        fn release(&mut self, target: &str) {
            self.0.remove(target);
        }
        fn touch(&mut self, target: &str, now: Instant) {
            if let Some(v) = self.0.get_mut(target) {
                v.1 = Some(now);
            }
        }
        fn owned_by_recent_first(&self, run: &str) -> Vec<String> {
            let mut entries: Vec<_> = self.0.iter().filter(|(_, v)| v.0 == run).collect();
            entries.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.cmp(b.0)));
            entries.into_iter().map(|(id, _)| id.clone()).collect()
        }
    }
    fn scope(run: &str) -> Scope {
        Scope::new(run.into(), Arc::new(ScopeConfig::new(true, false)))
    }
    fn attach(target: &str, session: &str, kind: &str) -> Value {
        json!({"method":"Target.attachedToTarget","params":{"sessionId":session,"targetInfo":{"targetId":target,"type":kind},"waitingForDebugger":true}})
    }
    fn command(id: u64, method: &str) -> Value {
        json!({"id":id,"method":method})
    }
    fn create(s: &mut Scope, own: &mut Registry, now: Instant, id: u64) {
        assert_eq!(
            s.on_client(command(id, "Target.createTarget"), own, now)
                .len(),
            1
        );
    }
    fn owned_session(s: &mut Scope, own: &mut Registry, now: Instant, target: &str, session: &str) {
        own.claim(target, &s.run_id);
        assert_eq!(
            s.on_upstream(attach(target, session, "page"), own, now)
                .len(),
            1
        );
    }
    fn client_frames(actions: &[Action]) -> Vec<&Value> {
        actions
            .iter()
            .filter_map(|a| {
                if let Action::ToClient(f) = a {
                    Some(f)
                } else {
                    None
                }
            })
            .collect()
    }
    fn assert_hidden(actions: &[Action], session: &str, waiting: bool) {
        assert_eq!(actions.len(), if waiting { 2 } else { 1 });
        for action in actions {
            let Action::ToUpstream(frame) = action else {
                panic!("hidden target leaked")
            };
            assert!(frame["id"].as_u64().unwrap() >= GATEWAY_ID);
        }
        if waiting {
            let Action::ToUpstream(run) = &actions[0] else {
                unreachable!()
            };
            assert_eq!(run["method"], "Runtime.runIfWaitingForDebugger");
            assert_eq!(run["sessionId"], session);
        }
        let Action::ToUpstream(detach) = actions.last().unwrap() else {
            unreachable!()
        };
        assert_eq!(detach["method"], "Target.detachFromTarget");
        assert_eq!(detach["params"]["sessionId"], session);
    }

    #[test]
    fn create_flushes_attach_before_response_and_hides_remainder() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        create(&mut s, &mut own, now, 1);
        assert!(s
            .on_upstream(attach("ours", "s", "page"), &mut own, now)
            .is_empty());
        assert!(s
            .on_upstream(attach("other", "x", "page"), &mut own, now)
            .is_empty());
        let response = json!({"id":1,"result":{"targetId":"ours"}});
        let out = s.on_upstream(response.clone(), &mut own, now);
        let frames = client_frames(&out);
        assert_eq!(frames[0]["params"]["sessionId"], "s");
        assert_eq!(frames[1], &response);
        assert_hidden(&out[1..3], "x", true);
        assert_eq!(own.owner("ours").as_deref(), Some("a"));
    }

    #[test]
    fn concurrent_creates_keep_unknown_attaches_until_last_response() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        create(&mut s, &mut own, now, 1);
        create(&mut s, &mut own, now, 2);
        s.on_upstream(attach("t1", "s1", "page"), &mut own, now);
        s.on_upstream(attach("t2", "s2", "page"), &mut own, now);
        let out = s.on_upstream(json!({"id":2,"result":{"targetId":"t2"}}), &mut own, now);
        assert_eq!(client_frames(&out).len(), 2);
        assert_eq!(s.buffer.len(), 1);
        let out = s.on_upstream(
            json!({"id":1,"error":{"code":-1,"message":"failed"}}),
            &mut own,
            now,
        );
        assert_hidden(&out[..2], "s1", true);
        assert_eq!(client_frames(&out).len(), 1);
    }

    #[test]
    fn popup_claim_does_not_steal_foreign_owner() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        own.claim("opener", "a");
        let mut popup = attach("popup", "p", "page");
        popup["params"]["targetInfo"]["openerId"] = json!("opener");
        assert_eq!(
            s.on_upstream(popup.clone(), &mut own, now),
            vec![Action::ToClient(popup.clone())]
        );
        assert_eq!(own.owner("popup").as_deref(), Some("a"));
        popup["params"]["targetInfo"]["targetId"] = json!("foreign");
        own.claim("foreign", "b");
        assert_hidden(&s.on_upstream(popup, &mut own, now), "p", true);
    }

    #[test]
    fn hidden_workers_and_foreign_pages_resume_detach_and_swallow_responses() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        for kind in ["page", "tab", "service_worker", "shared_worker", "other"] {
            let out = s.on_upstream(attach(kind, kind, kind), &mut own, now);
            assert_hidden(&out, kind, true);
            for a in out {
                if let Action::ToUpstream(f) = a {
                    assert!(s
                        .on_upstream(json!({"id":f["id"],"result":{}}), &mut own, now)
                        .is_empty());
                }
            }
        }
        let mut f = attach("idle", "idle", "page");
        f["params"]["waitingForDebugger"] = json!(false);
        assert_hidden(&s.on_upstream(f, &mut own, now), "idle", false);
    }

    #[test]
    fn late_recovery_holds_response_until_attach_even_after_ack() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        assert_hidden(
            &s.on_upstream(attach("t", "old", "page"), &mut own, now),
            "old",
            true,
        );
        create(&mut s, &mut own, now, 1);
        let response = json!({"id":1,"result":{"targetId":"t"}});
        let out = s.on_upstream(response.clone(), &mut own, now);
        let Action::ToUpstream(request) = &out[0] else {
            panic!("response released too early")
        };
        assert_eq!(request["method"], "Target.attachToTarget");
        assert_eq!(request["params"]["flatten"], true);
        assert!(s
            .on_upstream(
                json!({"id":request["id"],"result":{"sessionId":"new"}}),
                &mut own,
                now
            )
            .is_empty());
        let event = attach("t", "new", "page");
        assert_eq!(
            s.on_upstream(event.clone(), &mut own, now),
            vec![Action::ToClient(event), Action::ToClient(response)]
        );
    }

    #[test]
    fn late_recovery_error_or_destruction_replaces_success() {
        for destroyed in [false, true] {
            let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
            create(&mut s, &mut own, now, 1);
            let out = s.on_upstream(json!({"id":1,"result":{"targetId":"t"}}), &mut own, now);
            let Action::ToUpstream(request) = &out[0] else {
                unreachable!()
            };
            let failure = if destroyed {
                json!({"method":"Target.targetDestroyed","params":{"targetId":"t"}})
            } else {
                json!({"id":request["id"],"error":{"code":-1,"message":"private payload"}})
            };
            let out = s.on_upstream(failure, &mut own, now);
            assert_eq!(out[0], error(&json!({"id":1}), "target closed"));
            assert!(s.recovery.is_empty());
            if destroyed {
                assert!(own.owner("t").is_none());
            }
        }
    }

    #[test]
    fn timeouts_fail_closed_and_resume_all_buffered_targets() {
        for mode in ["create", "initial", "recovery"] {
            let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
            if mode == "initial" {
                s.on_client(command(1, "Target.setAutoAttach"), &mut own, now);
            } else {
                create(&mut s, &mut own, now, 1);
            }
            if mode == "recovery" {
                s.on_upstream(json!({"id":1,"result":{"targetId":"t"}}), &mut own, now);
            } else {
                s.on_upstream(attach("t", "s", "page"), &mut own, now);
            }
            assert!(s
                .on_tick(&mut own, now + TIMEOUT - Duration::from_millis(1))
                .is_empty());
            let out = s.on_tick(&mut own, now + TIMEOUT);
            if mode != "recovery" {
                assert_hidden(&out[..2], "s", true);
            }
            assert!(matches!(out.last(), Some(Action::CloseClient(_))));
            assert!(s
                .on_upstream(json!({"id":1,"result":{}}), &mut own, now)
                .is_empty());
            assert!(s
                .on_client(command(2, "Browser.getVersion"), &mut own, now)
                .is_empty());
        }
    }

    #[test]
    fn initial_burst_readopts_recent_first_without_touching_activity() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        own.claim("old", "a");
        own.claim("recent", "a");
        own.touch("recent", now);
        s.on_client(command(1, "Target.setAutoAttach"), &mut own, now);
        for t in ["old", "foreign", "recent"] {
            assert!(s
                .on_upstream(attach(t, t, "page"), &mut own, now)
                .is_empty());
        }
        let out = s.on_upstream(json!({"id":1,"result":{}}), &mut own, now);
        let frames = client_frames(&out);
        assert_eq!(frames[0]["params"]["targetInfo"]["targetId"], "recent");
        assert_eq!(frames[1]["params"]["targetInfo"]["targetId"], "old");
        assert_eq!(frames[2]["id"], 1);
        assert_hidden(&out[2..4], "foreign", true);
        assert_eq!(own.0["old"].1, None);
    }

    #[test]
    fn visible_children_pass_unknown_sessions_drop_and_detach_cleans_tree() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "page", "p");
        let mut child = attach("worker", "w", "service_worker");
        child["sessionId"] = json!("p");
        assert_eq!(
            s.on_upstream(child.clone(), &mut own, now),
            vec![Action::ToClient(child)]
        );
        let mut grandchild = attach("iframe", "i", "iframe");
        grandchild["sessionId"] = json!("w");
        s.on_upstream(grandchild, &mut own, now);
        for session in ["p", "w", "i"] {
            let f = json!({"sessionId":session,"method":"Runtime.consoleAPICalled"});
            assert_eq!(
                s.on_upstream(f.clone(), &mut own, now),
                vec![Action::ToClient(f)]
            );
        }
        let f = json!({"id":2,"sessionId":"unknown","method":"Page.navigate"});
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![error(&f, UNKNOWN_SESSION)]
        );
        assert!(s
            .on_upstream(
                json!({"sessionId":"unknown","method":"Runtime.consoleAPICalled"}),
                &mut own,
                now
            )
            .is_empty());
        let detached = json!({"method":"Target.detachedFromTarget","params":{"sessionId":"p"}});
        assert_eq!(
            s.on_upstream(detached.clone(), &mut own, now),
            vec![Action::ToClient(detached)]
        );
        assert!(s.sessions.is_empty());
        assert_eq!(own.owner("page").as_deref(), Some("a"));
    }

    #[test]
    fn buffered_child_frames_follow_parent_attach() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        create(&mut s, &mut own, now, 1);
        s.on_upstream(attach("t", "p", "page"), &mut own, now);
        let mut child = attach("w", "w", "service_worker");
        child["sessionId"] = json!("p");
        assert!(s.on_upstream(child, &mut own, now).is_empty());
        let event = json!({"sessionId":"w","method":"Runtime.consoleAPICalled"});
        assert!(s.on_upstream(event.clone(), &mut own, now).is_empty());
        let out = s.on_upstream(json!({"id":1,"result":{"targetId":"t"}}), &mut own, now);
        assert_eq!(client_frames(&out).len(), 4);
        assert_eq!(client_frames(&out)[2], &event);
    }

    #[test]
    fn destroy_releases_ownership_and_descendant_sessions() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        let event = json!({"method":"Target.targetDestroyed","params":{"targetId":"t"}});
        assert_eq!(
            s.on_upstream(event.clone(), &mut own, now),
            vec![Action::ToClient(event)]
        );
        assert!(s.sessions.is_empty());
        assert!(own.0.is_empty());
        own.claim("foreign", "b");
        assert!(s
            .on_upstream(
                json!({"method":"Target.targetDestroyed","params":{"targetId":"foreign"}}),
                &mut own,
                now
            )
            .is_empty());
        assert!(own.0.is_empty());
    }

    #[test]
    fn browser_allowlist_denies_unknown_and_foreign_target_commands() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        for method in [
            "Browser.close",
            "Browser.crash",
            "Browser.crashGpuProcess",
            "Storage.clearCookies",
            "Network.clearBrowserCookies",
            "Storage.clearDataForOrigin",
            "Unknown.method",
            "Target.setDiscoverTargets",
        ] {
            let f = command(1, method);
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![error(&f, DENIED)]
            );
        }
        own.claim("ours", "a");
        own.claim("foreign", "b");
        for (id, method) in [
            "Target.closeTarget",
            "Target.attachToTarget",
            "Target.activateTarget",
            "Target.getTargetInfo",
        ]
        .into_iter()
        .enumerate()
        {
            let mut f = json!({"id":id,"method":method,"params":{"targetId":"foreign"}});
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![error(&f, DENIED)]
            );
            f["params"]["targetId"] = json!("ours");
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![Action::ToUpstream(f)]
            );
        }
        for (id, method) in [
            "Browser.getVersion",
            "Target.getTargetInfo",
            "Browser.setDownloadBehavior",
            "Browser.grantPermissions",
            "Browser.resetPermissions",
            "Storage.setCookies",
            "Storage.getCookies",
        ]
        .into_iter()
        .enumerate()
        {
            let f = command(id as u64 + 100, method);
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![Action::ToUpstream(f)]
            );
        }
    }

    #[test]
    fn contexts_are_connection_owned_and_removed_only_on_success() {
        let (mut a, mut b, mut own, now) =
            (scope("a"), scope("b"), Registry::default(), Instant::now());
        a.on_client(command(1, "Target.createBrowserContext"), &mut own, now);
        a.on_upstream(
            json!({"id":1,"result":{"browserContextId":"ctx"}}),
            &mut own,
            now,
        );
        let dispose = json!({"id":2,"method":"Target.disposeBrowserContext","params":{"browserContextId":"ctx"}});
        assert_eq!(
            b.on_client(dispose.clone(), &mut own, now),
            vec![error(&dispose, DENIED)]
        );
        a.on_client(dispose.clone(), &mut own, now);
        a.on_upstream(json!({"id":2,"error":{"code":-1}}), &mut own, now);
        assert!(a.contexts.contains("ctx"));
        a.on_client(dispose, &mut own, now);
        a.on_upstream(json!({"id":2,"result":{}}), &mut own, now);
        assert!(a.contexts.is_empty());
    }

    #[test]
    fn get_targets_filters_foreign_pages_and_workers() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        own.claim("ours", "a");
        own.claim("foreign", "b");
        s.on_client(command(1, "Target.getTargets"), &mut own, now);
        let out=s.on_upstream(json!({"id":1,"result":{"targetInfos":[{"targetId":"ours","type":"page"},{"targetId":"foreign","type":"page"},{"targetId":"worker","type":"service_worker"},{"targetId":"browser","type":"browser"}]}}),&mut own,now);
        let frames = client_frames(&out);
        let infos = frames[0]["result"]["targetInfos"].as_array().unwrap();
        assert_eq!(infos.len(), 2);
        assert_eq!(infos[0]["targetId"], "ours");
        assert_eq!(infos[1]["type"], "browser");
    }

    #[test]
    fn focus_rewrite_and_activity_only_for_user_interactions() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        s.on_client(
            json!({"id":1,"method":"Runtime.evaluate","sessionId":"s"}),
            &mut own,
            now,
        );
        assert_eq!(own.0["t"].1, None);
        for (i, method) in [
            "Page.navigate",
            "Input.dispatchMouseEvent",
            "Page.bringToFront",
        ]
        .into_iter()
        .enumerate()
        {
            let time = now + Duration::from_secs(i as u64);
            let f = json!({"id":i,"method":method,"sessionId":"s"});
            let out = s.on_client(f.clone(), &mut own, time);
            assert_eq!(own.0["t"].1, Some(time));
            if method == "Page.bringToFront" {
                assert_eq!(out, vec![Action::ToClient(reply(&f, json!({})))]);
            }
        }
        let out=s.on_client(json!({"id":99,"method":"Target.createTarget","params":{"url":"about:blank","background":false}}),&mut own,now);
        let Action::ToUpstream(f) = &out[0] else {
            unreachable!()
        };
        assert_eq!(f["params"]["background"], true);
        s.cfg.set_steal_focus(true);
        let f = json!({"id":100,"method":"Page.bringToFront","sessionId":"s"});
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToUpstream(f)]
        );
        let f = command(101, "Target.createTarget");
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToUpstream(f)]
        );
    }

    #[test]
    fn kill_switch_is_exact_passthrough_without_registry_changes() {
        let (mut own, now) = (Registry::default(), Instant::now());
        let mut s = Scope::new("a".into(), Arc::new(ScopeConfig::new(false, false)));
        for f in [
            command(1, "Browser.close"),
            command(GATEWAY_ID, "Target.createTarget"),
            attach("t", "s", "page"),
            json!({"arbitrary":"frame"}),
        ] {
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![Action::ToUpstream(f.clone())]
            );
            assert_eq!(
                s.on_upstream(f.clone(), &mut own, now),
                vec![Action::ToClient(f)]
            );
        }
        assert!(own.0.is_empty());
        assert!(s.on_tick(&mut own, now + TIMEOUT).is_empty());
    }

    #[test]
    fn buffer_overflow_resumes_every_waiting_target_then_closes() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        create(&mut s, &mut own, now, 1);
        for i in 0..BUFFER_LIMIT {
            assert!(s
                .on_upstream(
                    attach(&format!("t{i}"), &format!("s{i}"), "page"),
                    &mut own,
                    now
                )
                .is_empty());
        }
        let out = s.on_upstream(attach("overflow", "overflow", "page"), &mut own, now);
        assert_eq!(out.len(), (BUFFER_LIMIT + 1) * 2 + 1);
        assert!(matches!(out.last(), Some(Action::CloseClient(_))));
        assert!(s.buffer.is_empty());
    }

    #[test]
    fn reserved_ids_and_malformed_params_fail_closed_without_payloads() {
        for f in [
            command(GATEWAY_ID, "secret"),
            json!({"id":1,"method":"Target.createTarget","params":"private"}),
        ] {
            let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
            let out = s.on_client(f, &mut own, now);
            let Action::CloseClient(reason) = &out[0] else {
                panic!("must fail closed")
            };
            assert!(!reason.contains("private"));
            assert!(!reason.contains("secret"));
        }
    }

    #[test]
    fn overlapping_initial_burst_and_create_hold_response_without_duplicate_attach() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        s.on_client(command(1, "Target.setAutoAttach"), &mut own, now);
        create(&mut s, &mut own, now, 2);
        let event = attach("t", "s", "page");
        s.on_upstream(event.clone(), &mut own, now);
        let response = json!({"id":2,"result":{"targetId":"t"}});
        assert!(s.on_upstream(response.clone(), &mut own, now).is_empty());
        let out = s.on_upstream(json!({"id":1,"result":{}}), &mut own, now);
        assert_eq!(out[0], Action::ToClient(event));
        assert_eq!(out[1], Action::ToClient(response));
        assert_eq!(out.len(), 3);
        assert!(s.recovery.is_empty());
    }

    #[test]
    fn unknown_session_lifecycle_cannot_change_ownership() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        let event = json!({"sessionId":"unknown","method":"Target.targetDestroyed","params":{"targetId":"t"}});
        assert!(s.on_upstream(event, &mut own, now).is_empty());
        assert_eq!(own.owner("t").as_deref(), Some("a"));
        assert!(s.visible("s"));
    }

    #[test]
    fn session_responses_are_isolated_from_browser_request_ids() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        s.on_client(command(1, "Browser.getVersion"), &mut own, now);
        s.on_client(
            json!({"id":1,"sessionId":"s","method":"Runtime.evaluate"}),
            &mut own,
            now,
        );
        let session = json!({"id":1,"sessionId":"s","result":{}});
        assert_eq!(
            s.on_upstream(session.clone(), &mut own, now),
            vec![Action::ToClient(session)]
        );
        let response = json!({"id":1,"result":{"product":"Chrome"}});
        assert_eq!(
            s.on_upstream(response.clone(), &mut own, now),
            vec![Action::ToClient(response)]
        );
    }

    fn on_session(id: u64, session: &str, method: &str, params: Value) -> Value {
        json!({"id":id,"sessionId":session,"method":method,"params":params})
    }

    #[test]
    fn session_scoped_target_and_browser_wide_commands_are_denied() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        own.claim("foreign", "b");
        let mut child = attach("w", "w", "service_worker");
        child["sessionId"] = json!("s");
        s.on_upstream(child, &mut own, now);
        let denied = [
            ("Target.attachToBrowserTarget", json!({})),
            ("Target.setDiscoverTargets", json!({"discover":true})),
            ("Target.createBrowserContext", json!({})),
            ("Target.createTarget", json!({"url":"about:blank"})),
            ("Target.getTargets", json!({})),
            ("Target.sendMessageToTarget", json!({"message":"{}"})),
            ("Target.exposeDevToolsProtocol", json!({"targetId":"t"})),
            ("Target.closeTarget", json!({"targetId":"foreign"})),
            ("Target.attachToTarget", json!({"targetId":"foreign"})),
            ("Target.activateTarget", json!({"targetId":"foreign"})),
            ("Target.getTargetInfo", json!({"targetId":"foreign"})),
            ("Target.detachFromTarget", json!({"sessionId":"unknown"})),
            ("Browser.close", json!({})),
            ("Browser.crash", json!({})),
            ("Browser.crashGpuProcess", json!({})),
            ("Browser.cancelDownload", json!({"guid":"g"})),
            ("Storage.clearCookies", json!({})),
            (
                "Storage.clearDataForOrigin",
                json!({"origin":"*","storageTypes":"all"}),
            ),
            ("Storage.clearDataForStorageKey", json!({})),
            ("Network.clearBrowserCookies", json!({})),
            ("Network.clearBrowserCache", json!({})),
        ];
        for (id, (method, params)) in denied.into_iter().enumerate() {
            let f = on_session(id as u64, "s", method, params);
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![error(&f, DENIED)],
                "{method}"
            );
        }
        assert!(s.pending_create.is_empty());
        let allowed = [
            (
                "Target.setAutoAttach",
                json!({"autoAttach":true,"flatten":true}),
            ),
            ("Target.detachFromTarget", json!({"sessionId":"w"})),
            ("Target.getTargetInfo", json!({})),
            ("Target.getTargetInfo", json!({"targetId":"t"})),
            ("Target.activateTarget", json!({"targetId":"t"})),
            ("Runtime.runIfWaitingForDebugger", json!({})),
            ("Browser.getWindowForTarget", json!({})),
            ("Network.setCacheDisabled", json!({"cacheDisabled":true})),
            ("Storage.getCookies", json!({})),
            ("Page.navigate", json!({"url":"about:blank"})),
        ];
        for (id, (method, params)) in allowed.into_iter().enumerate() {
            let f = on_session(100 + id as u64, "s", method, params);
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![Action::ToUpstream(f)],
                "{method}"
            );
        }
    }

    #[test]
    fn child_attaches_of_pages_tabs_or_the_browser_are_hidden_unless_owned() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        own.claim("foreign", "b");
        for (target, kind) in [
            ("browser", "browser"),
            ("foreign", "page"),
            ("unowned", "page"),
            ("foreign", "tab"),
        ] {
            let mut child = attach(target, "c", kind);
            child["sessionId"] = json!("s");
            let out = s.on_upstream(child, &mut own, now);
            assert_hidden(&out, "c", true);
            let Action::ToUpstream(detach) = out.last().unwrap() else {
                unreachable!()
            };
            assert_eq!(detach["sessionId"], "s");
            assert!(!s.visible("c"));
        }
        own.claim("ours", "a");
        let mut child = attach("ours", "c", "page");
        child["sessionId"] = json!("s");
        assert_eq!(
            s.on_upstream(child.clone(), &mut own, now),
            vec![Action::ToClient(child)]
        );
    }

    #[test]
    fn foreign_target_lifecycle_events_are_never_forwarded() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        let mut child = attach("frame", "f", "iframe");
        child["sessionId"] = json!("s");
        s.on_upstream(child, &mut own, now);
        own.claim("foreign", "b");
        for method in [
            "Target.targetCreated",
            "Target.targetInfoChanged",
            "Target.targetCrashed",
        ] {
            for session in [None, Some("s"), Some("f")] {
                for (target, forwarded) in [
                    ("foreign", false),
                    ("user", false),
                    ("t", true),
                    ("frame", true),
                ] {
                    let mut f = json!({"method":method,"params":{"targetInfo":{"targetId":target,"type":"page"},"targetId":target}});
                    if let Some(session) = session {
                        f["sessionId"] = json!(session);
                    }
                    let out = s.on_upstream(f.clone(), &mut own, now);
                    assert_eq!(out.is_empty(), !forwarded, "{method} {session:?} {target}");
                }
            }
        }
        for target in ["foreign", "user"] {
            let f = json!({"sessionId":"s","method":"Target.targetDestroyed","params":{"targetId":target}});
            assert!(s.on_upstream(f, &mut own, now).is_empty());
        }
        assert_eq!(own.owner("t").as_deref(), Some("a"));
    }

    #[test]
    fn released_sessions_stay_visible_until_their_detach() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        let mut child = attach("w", "w", "service_worker");
        child["sessionId"] = json!("s");
        s.on_upstream(child, &mut own, now);
        // Tab GC / run deletion / the manager seeing the target die first.
        own.release("t");
        let event = json!({"sessionId":"w","method":"Runtime.consoleAPICalled"});
        assert_eq!(
            s.on_upstream(event.clone(), &mut own, now),
            vec![Action::ToClient(event)]
        );
        let f = json!({"id":1,"sessionId":"s","method":"Runtime.evaluate"});
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToUpstream(f)]
        );
        let detached =
            json!({"method":"Target.detachedFromTarget","params":{"sessionId":"s","targetId":"t"}});
        assert_eq!(
            s.on_upstream(detached.clone(), &mut own, now),
            vec![Action::ToClient(detached)]
        );
        assert!(s.sessions.is_empty());
        let f = json!({"id":2,"sessionId":"s","method":"Runtime.evaluate"});
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![error(&f, UNKNOWN_SESSION)]
        );
    }

    #[test]
    fn popups_inherit_the_openers_activity_but_creates_are_new() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "opener", "o");
        own.touch("opener", now);
        own.claim("recent", "a");
        own.touch("recent", now + Duration::from_secs(1));
        let mut popup = attach("popup", "p", "page");
        popup["params"]["targetInfo"]["openerId"] = json!("opener");
        let later = now + Duration::from_secs(5);
        assert_eq!(
            client_frames(&s.on_upstream(popup, &mut own, later)).len(),
            1
        );
        assert_eq!(own.0["popup"], ("a".to_string(), Some(now)));
        assert_eq!(own.owned_by_recent_first("a")[0], "recent");
    }

    #[test]
    fn download_events_reach_only_the_run_that_started_them() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        let frame = json!({"sessionId":"s","method":"Page.frameAttached","params":{"frameId":"sub","parentFrameId":"t"}});
        s.on_upstream(frame, &mut own, now);
        let begin = |frame: &str, guid: &str| json!({"method":"Browser.downloadWillBegin","params":{"frameId":frame,"guid":guid,"url":"u"}});
        let progress = |guid: &str, state: &str| json!({"method":"Browser.downloadProgress","params":{"guid":guid,"state":state}});
        for (frame, guid) in [("t", "g1"), ("sub", "g2")] {
            let f = begin(frame, guid);
            assert_eq!(
                s.on_upstream(f.clone(), &mut own, now),
                vec![Action::ToClient(f)]
            );
        }
        assert!(s
            .on_upstream(begin("foreign", "g3"), &mut own, now)
            .is_empty());
        assert!(s
            .on_upstream(progress("g3", "inProgress"), &mut own, now)
            .is_empty());
        let f = progress("g1", "completed");
        assert_eq!(
            s.on_upstream(f.clone(), &mut own, now),
            vec![Action::ToClient(f)]
        );
        assert!(!s.downloads.contains("g1"));
        let detached =
            json!({"sessionId":"s","method":"Page.frameDetached","params":{"frameId":"sub"}});
        s.on_upstream(detached, &mut own, now);
        assert!(s.on_upstream(begin("sub", "g4"), &mut own, now).is_empty());
    }

    #[test]
    fn window_bounds_only_for_windows_of_this_runs_targets() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        own.claim("foreign", "b");
        let bounds = |id: u64, window: u64| {
            on_session(
                id,
                "s",
                "Browser.setWindowBounds",
                json!({"windowId":window,"bounds":{"width":800}}),
            )
        };
        for f in [
            bounds(1, 5),
            on_session(2, "s", "Browser.getWindowBounds", json!({"windowId":5})),
        ] {
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![error(&f, DENIED)]
            );
        }
        let foreign = on_session(
            3,
            "s",
            "Browser.getWindowForTarget",
            json!({"targetId":"foreign"}),
        );
        assert_eq!(
            s.on_client(foreign.clone(), &mut own, now),
            vec![error(&foreign, DENIED)]
        );
        let get = on_session(4, "s", "Browser.getWindowForTarget", json!({}));
        assert_eq!(
            s.on_client(get.clone(), &mut own, now),
            vec![Action::ToUpstream(get)]
        );
        let reply = json!({"id":4,"sessionId":"s","result":{"windowId":5,"bounds":{}}});
        assert_eq!(
            s.on_upstream(reply.clone(), &mut own, now),
            vec![Action::ToClient(reply)]
        );
        let f = bounds(5, 5);
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToUpstream(f)]
        );
        let f = bounds(6, 6);
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![error(&f, DENIED)]
        );
        // A same-id reply to some other request doesn't grant a window.
        s.on_client(
            on_session(7, "s", "Runtime.evaluate", json!({})),
            &mut own,
            now,
        );
        s.on_upstream(
            json!({"id":7,"sessionId":"s","result":{"windowId":9}}),
            &mut own,
            now,
        );
        assert!(!s.windows.contains(&9));
    }

    #[test]
    fn cancel_download_only_for_this_runs_downloads() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        s.on_upstream(
            json!({"method":"Browser.downloadWillBegin","params":{"frameId":"t","guid":"mine"}}),
            &mut own,
            now,
        );
        s.on_upstream(
            json!({"method":"Browser.downloadWillBegin","params":{"frameId":"foreign","guid":"theirs"}}),
            &mut own,
            now,
        );
        let cancel = |id: u64, guid: &str| json!({"id":id,"method":"Browser.cancelDownload","params":{"guid":guid}});
        let f = cancel(1, "mine");
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToUpstream(f)]
        );
        for (id, guid) in [(2, "theirs"), (3, "unknown")] {
            let f = cancel(id, guid);
            assert_eq!(
                s.on_client(f.clone(), &mut own, now),
                vec![error(&f, DENIED)]
            );
        }
        let f = on_session(4, "s", "Browser.cancelDownload", json!({"guid":"theirs"}));
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![error(&f, DENIED)]
        );
    }

    #[test]
    fn duplicate_root_attach_after_late_recovery_is_detached() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        create(&mut s, &mut own, now, 1);
        let response = json!({"id":1,"result":{"targetId":"t"}});
        let out = s.on_upstream(response.clone(), &mut own, now);
        let Action::ToUpstream(request) = &out[0] else {
            unreachable!()
        };
        assert_eq!(request["method"], "Target.attachToTarget");
        let auto = attach("t", "auto", "page");
        assert_eq!(
            s.on_upstream(auto.clone(), &mut own, now),
            vec![Action::ToClient(auto), Action::ToClient(response)]
        );
        // The gateway's own attach lands second: never shown, detached.
        assert_hidden(
            &s.on_upstream(attach("t", "gateway", "page"), &mut own, now),
            "gateway",
            true,
        );
        assert!(!s.visible("gateway"));
        // An attach the client asked for is still forwarded.
        let f = json!({"id":2,"method":"Target.attachToTarget","params":{"targetId":"t","flatten":true}});
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToUpstream(f)]
        );
        let explicit = attach("t", "explicit", "page");
        assert_eq!(
            s.on_upstream(explicit.clone(), &mut own, now),
            vec![Action::ToClient(explicit)]
        );
        assert!(s.client_attaches.is_empty());
        // A failed client attach doesn't leave an allowance behind.
        let f = json!({"id":3,"method":"Target.attachToTarget","params":{"targetId":"t"}});
        s.on_client(f, &mut own, now);
        s.on_upstream(
            json!({"id":3,"error":{"code":-1,"message":"x"}}),
            &mut own,
            now,
        );
        assert!(s.client_attaches.is_empty());
    }

    #[test]
    fn live_settings_apply_without_reconnect_and_isolation_switch_closes() {
        let (mut own, now) = (Registry::default(), Instant::now());
        let cfg = Arc::new(ScopeConfig::new(true, false));
        let mut s = Scope::new("a".into(), cfg.clone());
        owned_session(&mut s, &mut own, now, "t", "s");
        let f = json!({"id":1,"method":"Page.bringToFront","sessionId":"s"});
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToClient(reply(&f, json!({})))]
        );
        cfg.set_steal_focus(true);
        let f = json!({"id":2,"method":"Page.bringToFront","sessionId":"s"});
        assert_eq!(
            s.on_client(f.clone(), &mut own, now),
            vec![Action::ToUpstream(f)]
        );
        // Isolation switched off: held targets are resumed, the socket closes.
        create(&mut s, &mut own, now, 3);
        s.on_upstream(attach("held", "h", "page"), &mut own, now);
        assert!(cfg.set_isolation(false));
        assert!(!cfg.set_isolation(false));
        let out = s.on_tick(&mut own, now);
        assert_hidden(&out[..2], "h", true);
        assert!(matches!(out.last(), Some(Action::CloseClient(_))));
        assert!(s
            .on_client(command(4, "Browser.getVersion"), &mut own, now)
            .is_empty());
        // And the other way round.
        let mut p = Scope::new("a".into(), cfg.clone());
        assert_eq!(
            p.on_client(command(1, "Browser.close"), &mut own, now)
                .len(),
            1
        );
        cfg.set_isolation(true);
        assert!(matches!(
            p.on_upstream(json!({"method":"x"}), &mut own, now).last(),
            Some(Action::CloseClient(_))
        ));
    }

    #[test]
    fn failed_get_targets_response_is_unchanged() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        s.on_client(command(1, "Target.getTargets"), &mut own, now);
        let response = json!({"id":1,"error":{"code":-1,"message":"failed"}});
        assert_eq!(
            s.on_upstream(response.clone(), &mut own, now),
            vec![Action::ToClient(response)]
        );
    }

    #[test]
    fn malformed_create_success_closes_and_drains_waiting_targets() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        create(&mut s, &mut own, now, 1);
        s.on_upstream(attach("t", "s", "page"), &mut own, now);
        let out = s.on_upstream(json!({"id":1,"result":{}}), &mut own, now);
        assert_hidden(&out[..2], "s", true);
        assert!(matches!(out.last(), Some(Action::CloseClient(_))));
    }

    // The recorded clients were not scoped. Replay their attempted commands too:
    // blocked commands must never accidentally authorize their recorded responses.
    fn replay(transcript: &str) {
        let (mut own, base) = (Registry::default(), Instant::now());
        let mut clients: HashMap<u64, Scope> = HashMap::new();
        let mut attaches = 0;
        let mut hidden = 0;
        let mut popups = 0;
        let mut waiting = HashSet::new();
        let mut resumed = HashSet::new();
        let mut detached = HashSet::new();
        for line in transcript.lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            let (Some(conn), Some(dir), Some(frame)) =
                (row["conn"].as_u64(), row["dir"].as_str(), row.get("msg"))
            else {
                continue;
            };
            let run = if conn == 1 || conn == 2 { "a" } else { "b" };
            let s = clients.entry(conn).or_insert_with(|| scope(run));
            let now = base + Duration::from_millis(row["t"].as_u64().unwrap() % 100000);
            if dir == "B>C"
                && frame["method"] == "Target.attachedToTarget"
                && frame["params"]["waitingForDebugger"] == true
            {
                waiting.insert((conn, string(&frame["params"], "sessionId").to_owned()));
            }
            let actions = if dir == "C>B" {
                s.on_client(frame.clone(), &mut own, now)
            } else {
                s.on_upstream(frame.clone(), &mut own, now)
            };
            for action in &actions {
                assert!(
                    !matches!(action, Action::CloseClient(_)),
                    "fixture unexpectedly closed"
                );
                if let Action::ToClient(f) = action {
                    if f["method"] == "Target.attachedToTarget" && f.get("sessionId").is_none() {
                        let info = &f["params"]["targetInfo"];
                        assert_eq!(own.owner(string(info, "targetId")).as_deref(), Some(run));
                        assert!(matches!(string(info, "type"), "page" | "tab"));
                        attaches += 1;
                        if info.get("openerId").is_some() {
                            popups += 1;
                        }
                    }
                    if let Some(session) = f["sessionId"].as_str() {
                        // Commands the unscoped recording sent on sessions this
                        // scope never showed get an error, never a payload.
                        assert!(
                            s.visible(session)
                                || f["error"]["message"] == UNKNOWN_SESSION
                                || f["error"]["message"] == DENIED
                        );
                    }
                }
                if let Action::ToUpstream(f) = action {
                    if f["method"] == "Runtime.runIfWaitingForDebugger" {
                        resumed.insert((conn, string(f, "sessionId").to_owned()));
                    }
                    if f["id"].as_u64().unwrap_or(0) >= GATEWAY_ID
                        && f["method"] == "Target.detachFromTarget"
                    {
                        hidden += 1;
                        detached.insert((conn, string(&f["params"], "sessionId").to_owned()));
                    }
                }
            }
            if dir == "B>C"
                && frame["method"] == "Target.attachedToTarget"
                && frame.get("sessionId").is_none()
            {
                let session = string(&frame["params"], "sessionId");
                let detach=actions.iter().position(|a| matches!(a,Action::ToUpstream(f) if f["method"]=="Target.detachFromTarget" && f["params"]["sessionId"]==session));
                if let Some(index) = detach {
                    if frame["params"]["waitingForDebugger"] == true {
                        assert!(index > 0);
                        assert!(
                            matches!(&actions[index-1],Action::ToUpstream(f) if f["method"]=="Runtime.runIfWaitingForDebugger" && f["sessionId"]==session)
                        );
                    }
                }
            }
        }
        for session in waiting.intersection(&detached) {
            assert!(
                resumed.contains(session),
                "hidden waiting session was never resumed"
            );
        }
        assert!(attaches > 0);
        assert!(hidden > 0);
        assert!(clients
            .values()
            .all(|s| s.pending_create.is_empty() && s.recovery.is_empty() && s.buffer.is_empty()));
        // A second simulated connection must never see the first run's owned tabs.
        let mut foreign = scope("unrelated");
        for target in own.0.keys().cloned().collect::<Vec<_>>() {
            assert_hidden(
                &foreign.on_upstream(attach(&target, &target, "page"), &mut own, base),
                &target,
                true,
            );
        }
        if clients.len() == 1 {
            assert!(popups > 0);
        }
        // Reconnect with the registry retained, reverse Chrome's attach order.
        let recent = own.owned_by_recent_first("a");
        let mut reconnect = scope("a");
        reconnect.on_client(command(1, "Target.setAutoAttach"), &mut own, base);
        for target in recent.iter().rev() {
            assert!(reconnect
                .on_upstream(attach(target, target, "page"), &mut own, base)
                .is_empty());
        }
        let out = reconnect.on_upstream(json!({"id":1,"result":{}}), &mut own, base);
        let readopted: Vec<_> = client_frames(&out)
            .iter()
            .filter_map(|f| f["params"]["targetInfo"]["targetId"].as_str())
            .collect();
        assert_eq!(readopted, recent);
    }

    #[test]
    fn replay_single_client_popup_and_workers() {
        replay(include_str!(
            "fixtures/a1-single-client-connect-newtab-popup-sw-dispose.ndjson"
        ));
    }
    #[test]
    fn replay_multiple_clients_and_reconnect() {
        replay(include_str!(
            "fixtures/a2-a3-a5-four-clients-user-tabs-kill-reconnect.ndjson"
        ));
    }
}
