//! Pure CDP connection scoping. No transport or browser lifetime management lives here.
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const GATEWAY_ID: u64 = 1 << 40;
const BUFFER_LIMIT: usize = 256;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug)]
pub struct ScopeConfig {
    pub isolation: bool,
    pub steal_focus: bool,
}

pub trait Ownership {
    fn owner(&self, target_id: &str) -> Option<String>;
    fn claim(&mut self, target_id: &str, run_id: &str);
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

pub struct Scope {
    run_id: String,
    cfg: ScopeConfig,
    sessions: HashMap<String, Session>,
    pending_create: HashMap<u64, Instant>,
    requests: HashMap<u64, (String, Option<String>)>,
    session_target_lists: HashSet<(String, u64)>,
    initial: Option<(u64, Instant)>,
    initialized: bool,
    buffer: Vec<Value>,
    hidden: HashSet<String>,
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

impl Scope {
    pub fn new(run_id: String, cfg: ScopeConfig) -> Self {
        Self {
            run_id,
            cfg,
            sessions: HashMap::new(),
            pending_create: HashMap::new(),
            requests: HashMap::new(),
            session_target_lists: HashSet::new(),
            initial: None,
            initialized: false,
            buffer: Vec::new(),
            hidden: HashSet::new(),
            contexts: HashSet::new(),
            recovery: HashMap::new(),
            next_id: GATEWAY_ID,
            closed: false,
        }
    }

    fn owned(&self, own: &dyn Ownership, target: &str) -> bool {
        own.owner(target).as_deref() == Some(self.run_id.as_str())
    }

    fn visible(&self, session: &str, own: &dyn Ownership) -> bool {
        let Some(entry) = self.sessions.get(session) else {
            return false;
        };
        match &entry.parent {
            Some(parent) => self.visible(parent, own),
            None => self.owned(own, &entry.target),
        }
    }

    fn command(&mut self, method: &str, params: Value, session: Option<&str>) -> Value {
        let mut frame = json!({"id": self.next_id, "method": method, "params": params});
        self.next_id += 1;
        if let Some(session) = session {
            frame["sessionId"] = json!(session);
        }
        frame
    }

    fn hide(&mut self, frame: &Value) -> Vec<Action> {
        let params = &frame["params"];
        let session = string(params, "sessionId");
        self.hidden
            .insert(string(&params["targetInfo"], "targetId").into());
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

    fn stop(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        for frame in std::mem::take(&mut self.buffer) {
            if frame["method"] == "Target.attachedToTarget" {
                out.extend(self.hide(&frame));
            }
        }
        self.closed = true;
        out.push(Action::CloseClient(
            "Devdy Browser scope could not resolve targets".into(),
        ));
        out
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

    pub fn on_client(
        &mut self,
        mut frame: Value,
        own: &mut dyn Ownership,
        now: Instant,
    ) -> Vec<Action> {
        if !self.cfg.isolation {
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
            if !self.visible(session, own) {
                return Vec::new();
            }
        }
        let target_ok =
            params.get("targetId").is_none() || self.owned(own, string(params, "targetId"));
        let context_ok = params.get("browserContextId").is_none()
            || self.contexts.contains(string(params, "browserContextId"));
        let detach_ok =
            method != "Target.detachFromTarget" || self.visible(string(params, "sessionId"), own);
        let allowed = session.is_some()
            || match method.as_str() {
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
                "Target.disposeBrowserContext" => {
                    self.contexts.contains(string(params, "browserContextId"))
                }
                "Target.closeTarget" | "Target.attachToTarget" | "Target.activateTarget" => {
                    self.owned(own, string(params, "targetId"))
                }
                _ => false,
            };
        if !allowed || !target_ok || !context_ok || !detach_ok {
            return vec![error(&frame, "denied by Devdy Browser")];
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
        if method == "Page.bringToFront" && !self.cfg.steal_focus {
            return vec![Action::ToClient(reply(&frame, json!({})))];
        }
        if method == "Target.getTargets" {
            if let Some(session) = session {
                self.session_target_lists.insert((session.to_owned(), id));
            }
        }
        if session.is_none() {
            if self.requests.contains_key(&id) {
                return self.stop();
            }
            self.requests.insert(
                id,
                (
                    method.clone(),
                    params["browserContextId"].as_str().map(str::to_owned),
                ),
            );
            if method == "Target.createTarget" {
                self.pending_create.insert(id, now);
                if !self.cfg.steal_focus {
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
        self.session_target_lists.retain(|(id, _)| id != session);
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

    pub fn on_upstream(
        &mut self,
        mut frame: Value,
        own: &mut dyn Ownership,
        now: Instant,
    ) -> Vec<Action> {
        if !self.cfg.isolation {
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
            if !self.visible(parent, own) {
                if self.buffer.iter().any(|f| {
                    f["method"] == "Target.attachedToTarget" && f["params"]["sessionId"] == parent
                }) {
                    return self.buffer(frame);
                }
                return Vec::new();
            }
        }
        if method == "Target.targetDestroyed" {
            let target = string(&frame["params"], "targetId").to_owned();
            let visible = frame.get("sessionId").is_some() || self.owned(own, &target);
            own.release(&target);
            self.hidden.remove(&target);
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
                if own.owner(&target).is_none() && self.owned(own, string(info, "openerId")) {
                    own.claim(&target, &self.run_id);
                }
                if !self.owned(own, &target) {
                    if own.owner(&target).is_none() && !self.pending_create.is_empty() {
                        return self.buffer(frame);
                    }
                    return self.hide(&frame);
                }
            }
            if session.is_empty() || self.sessions.contains_key(&session) {
                return self.stop();
            }
            self.hidden.remove(&target);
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
            let visible = self.visible(session, own);
            self.remove_session(session);
            self.buffer
                .retain(|f| f["params"]["sessionId"] != session && f["sessionId"] != session);
            return if visible {
                vec![Action::ToClient(frame)]
            } else {
                Vec::new()
            };
        }
        if frame.get("sessionId").is_some() {
            if let Some(id) = frame["id"].as_u64() {
                if self
                    .session_target_lists
                    .remove(&(string(&frame, "sessionId").to_owned(), id))
                {
                    self.filter_targets(&mut frame, own);
                }
            }
            return vec![Action::ToClient(frame)];
        }
        if let Some(id) = frame["id"].as_u64() {
            let Some((request, context)) = self.requests.remove(&id) else {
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
            if request == "Target.createTarget" {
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
            if request == "Target.getTargets" {
                self.filter_targets(&mut frame, own);
            }
            if request == "Target.createBrowserContext" {
                if let Some(context) = frame["result"]["browserContextId"].as_str() {
                    self.contexts.insert(context.into());
                }
            }
            if request == "Target.disposeBrowserContext" && frame.get("error").is_none() {
                if let Some(context) = context {
                    self.contexts.remove(&context);
                }
            }
            return vec![Action::ToClient(frame)];
        }
        if method.starts_with("Target.") {
            let info = &frame["params"]["targetInfo"];
            if !self.owned(own, string(info, "targetId")) {
                return Vec::new();
            }
        }
        vec![Action::ToClient(frame)]
    }

    pub fn on_tick(&mut self, _own: &mut dyn Ownership, now: Instant) -> Vec<Action> {
        if !self.cfg.isolation || self.closed {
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
        Scope::new(
            run.into(),
            ScopeConfig {
                isolation: true,
                steal_focus: false,
            },
        )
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
        assert!(s
            .on_client(
                json!({"id":2,"sessionId":"unknown","method":"Page.navigate"}),
                &mut own,
                now
            )
            .is_empty());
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
                vec![error(&f, "denied by Devdy Browser")]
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
                vec![error(&f, "denied by Devdy Browser")]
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
            vec![error(&dispose, "denied by Devdy Browser")]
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
        s.cfg.steal_focus = true;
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
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        s.cfg.isolation = false;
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
        assert!(s.visible("s", &own));
    }

    #[test]
    fn session_get_targets_is_filtered_and_isolated_from_browser_request_ids() {
        let (mut s, mut own, now) = (scope("a"), Registry::default(), Instant::now());
        owned_session(&mut s, &mut own, now, "t", "s");
        s.on_client(command(1, "Browser.getVersion"), &mut own, now);
        s.on_client(
            json!({"id":1,"sessionId":"s","method":"Target.getTargets"}),
            &mut own,
            now,
        );
        let out = s.on_upstream(json!({"id":1,"sessionId":"s","result":{"targetInfos":[{"targetId":"t","type":"page"},{"targetId":"foreign","type":"page"}]}}), &mut own, now);
        assert_eq!(
            client_frames(&out)[0]["result"]["targetInfos"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let response = json!({"id":1,"result":{"product":"Chrome"}});
        assert_eq!(
            s.on_upstream(response.clone(), &mut own, now),
            vec![Action::ToClient(response)]
        );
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
                        assert!(s.visible(session, &own));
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
