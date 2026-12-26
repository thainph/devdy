//! terraform with several AWS accounts in one command (plan
//! `terraform-multi-aws-accounts-plan.md` §2, §4).
//!
//! A terraform request may name several of the project's enabled AWS accounts
//! (`DEVDY_AWS_ACCOUNTS='mgmt,chemico-log-admin=log'`) and/or carry the literal
//! `profile = "…"` values the shim found in the `.tf` files. The broker
//! resolves every account up front, asks once for the whole set, then hands the
//! shim a random **grant** instead of secrets. The terraform child's AWS config
//! points each profile at the `devdy-aws-cred.mjs` `credential_process` helper,
//! which trades `grant + account index` for short-lived creds over the same
//! socket (`tool: "aws_cred"`). No secret ever lands in a file, env or argv.
//!
//! Grant lifetime (§4.2–4.3):
//!   - at most the shim's broker connection: [`ConnState`]'s `Drop` revokes the
//!     grants created on it, whichever way `handle_connection` returns;
//!   - bounded by the run: [`mark_run_gone`] (called from `BrokerRunGuard`'s
//!     `Drop`) starts a [`RUN_GONE_GRACE`] window, permanently;
//!   - never older than [`GRANT_MAX_AGE`].
//!
//! Times are wall-clock unix seconds ([`now`]): `Instant` stops while a Mac
//! sleeps. A clock that went backwards by more than 60 s counts as expired.
//! These bound *mistakes* (a `setsid` terraform outliving its run); they are
//! not a security boundary — any same-user process can talk to the broker.

use std::collections::HashMap;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use super::token::{self, AwsRuntimeMetadata};
use super::{audit, ApproverResolver, BrokerRequest, BrokerResponse};
use crate::db::Db;

/// Tool name of the `credential_process` helper's requests.
pub const CRED_TOOL: &str = "aws_cred";
/// Most distinct AWS accounts one terraform command may use.
pub const MAX_ACCOUNTS: usize = 8;
/// Most `.tf` profile literals considered per request.
pub const MAX_TF_PROFILES: usize = 32;
/// Absolute grant lifetime (seconds).
pub const GRANT_MAX_AGE: i64 = 12 * 60 * 60;
/// How long a grant keeps working after its run ended (seconds).
pub const RUN_GONE_GRACE: i64 = 10 * 60;
/// Backwards clock jumps up to this many seconds (NTP) count as no time passed.
const CLOCK_SKEW: i64 = 60;

/// Deny-reason markers (plan §4.5). Carry no secret.
pub const AWS_ACCOUNT_CONFLICT: &str = "aws_account_conflict";
pub const AWS_TOO_MANY_ACCOUNTS: &str = "aws_too_many_accounts";
pub const AWS_INVALID_PROFILE_NAME: &str = "aws_invalid_profile_name";
pub const AWS_PROFILE_CONFLICT: &str = "aws_profile_conflict";
pub const AWS_INVALID_REGION: &str = "aws_invalid_region";
pub const AWS_MULTI_SESSION: &str = "aws_multi_session";

/// `p=sel` entry of `DEVDY_AWS_ACCOUNTS`: profile name `profile` for the
/// account `account` (a selector) names.
#[derive(Debug, Clone, Deserialize)]
pub struct AwsProfileAlias {
    pub profile: String,
    pub account: String,
}

/// The multi-account part of a terraform allow. No secret: creds only travel
/// through `aws_cred`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AwsMultiResp {
    /// Random 256-bit grant id (hex). Not logged, not audited.
    pub grant: String,
    pub default_index: usize,
    /// Region of the project's default account — what the run sandbox config
    /// and `AWS_REGION` were set to; the shim drops an inherited `AWS_REGION`
    /// equal to it so each profile's own region applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox_region: Option<String>,
    pub accounts: Vec<AwsMultiAccount>,
    pub profiles: Vec<AwsMultiProfile>,
    pub unmatched_profiles: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AwsMultiAccount {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub region: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AwsMultiProfile {
    pub name: String,
    pub index: usize,
}

/// The resolved account set of a multi request (before approval). `accounts[0]`
/// is the default.
pub struct AwsMultiPlan {
    pub accounts: Vec<AwsRuntimeMetadata>,
    pub profiles: Vec<AwsMultiProfile>,
    pub unmatched_profiles: Vec<String>,
    pub warnings: Vec<String>,
}

/// What the broker answers to an `aws_multi: true` terraform request.
pub enum MultiOutcome {
    /// Nothing explicit to generate (no `DEVDY_AWS_ACCOUNTS`, no matching
    /// literal): old single-account response, plus the literals that matched
    /// no enabled account.
    Single {
        unmatched: Vec<String>,
    },
    Multi(AwsMultiPlan),
}

/// AWS profile name accepted in a generated config:
/// `^[A-Za-z0-9][A-Za-z0-9._@+-]{0,63}$` and not `default`. Mirrors
/// `validProfileName` in `sidecar-proxy/aws-multi.mjs`.
pub fn valid_profile_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'@' | b'+' | b'-'))
        && name != "default"
}

fn trimmed(v: &str) -> Option<&str> {
    Some(v.trim()).filter(|s| !s.is_empty())
}

/// Resolve the account set of a terraform request (plan §2). `Ok(None)` when
/// the request is not a multi request (old shim / no env / no literal). `Err`
/// = the deny reason (no secret; labels / ids only).
pub async fn plan_aws_multi(db: &Db, req: &BrokerRequest) -> Result<Option<MultiOutcome>, String> {
    if !req.aws_multi {
        return Ok(None);
    }
    let (all, default_id) = token::aws_accounts_with_default(db, &req.project_id).await?;
    build_plan(&all, default_id.as_deref(), req).map(Some)
}

/// Pure core of [`plan_aws_multi`] over a loaded account list.
fn build_plan(
    all: &[AwsRuntimeMetadata],
    default_id: Option<&str>,
    req: &BrokerRequest,
) -> Result<MultiOutcome, String> {
    let pick = |sel: &str| -> Result<usize, String> {
        token::pick_aws_index(all, default_id, Some(sel))?
            .ok_or_else(|| format!("{}: no AWS account enabled", token::UNKNOWN_CLOUD_ACCOUNT))
    };
    let explicit: Vec<&str> = req.aws_accounts.iter().filter_map(|s| trimmed(s)).collect();
    let single_sel = req.aws_account.as_deref().and_then(trimmed);

    // Ordered, de-duplicated account indices into `all`; [0] = default.
    let mut order: Vec<usize> = Vec::new();
    fn add(order: &mut Vec<usize>, i: usize) -> usize {
        match order.iter().position(|&x| x == i) {
            Some(p) => p,
            None => {
                order.push(i);
                order.len() - 1
            }
        }
    }

    // 1. Default + every explicit selector (unknown → deny before any prompt).
    if let Some(first) = explicit.first() {
        let first = pick(first)?;
        if let Some(sel) = single_sel {
            if pick(sel)? != first {
                return Err(format!(
                    "{AWS_ACCOUNT_CONFLICT}: {} names a different AWS account than the first entry of DEVDY_AWS_ACCOUNTS (the first entry is the default) — set only one",
                    token::AWS_ACCOUNT_ENV
                ));
            }
        }
        for sel in &explicit {
            let i = pick(sel)?;
            add(&mut order, i);
        }
    } else {
        match token::pick_aws_index(all, default_id, single_sel)? {
            Some(i) => {
                add(&mut order, i);
            }
            // No AWS account at all: nothing to generate (Azure-only project).
            None => {
                return Ok(MultiOutcome::Single {
                    unmatched: Vec::new(),
                })
            }
        }
    }

    // 2. Level 1: explicit aliases `p=sel`.
    let mut names: Vec<(String, usize, u8)> = Vec::new(); // (name, position in order, level)
    for alias in &req.aws_profile_aliases {
        let name = alias.profile.trim();
        if !valid_profile_name(name) {
            // Echo only a printable, bounded form.
            let shown: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
            return Err(format!(
                "{AWS_INVALID_PROFILE_NAME}: \"{shown}\" is not a usable AWS profile name (letters, digits, . _ @ + -; not \"default\")"
            ));
        }
        let Some(sel) = trimmed(&alias.account) else {
            return Err(format!(
                "{AWS_INVALID_PROFILE_NAME}: \"{name}\" has no account"
            ));
        };
        let pos = add(&mut order, pick(sel)?);
        match names.iter().find(|(n, _, _)| n == name) {
            Some((_, p, _)) if *p != pos => {
                return Err(format!("{AWS_PROFILE_CONFLICT}: profile \"{name}\" is mapped to two different AWS accounts"));
            }
            Some(_) => {}
            None => names.push((name.to_string(), pos, 1)),
        }
    }

    // 3. Level 2: `.tf` literals naming an enabled account.
    let mut unmatched: Vec<String> = Vec::new();
    let mut matched_literals = 0usize;
    let mut seen: Vec<&str> = Vec::new();
    for lit in req
        .aws_tf_profiles
        .iter()
        .take(MAX_TF_PROFILES)
        .filter_map(|s| trimmed(s))
    {
        if seen.contains(&lit) {
            continue;
        }
        seen.push(lit);
        // `default` always exists; an explicit alias already provides the name.
        if lit == "default" || names.iter().any(|(n, _, l)| *l == 1 && n == lit) {
            continue;
        }
        match token::pick_aws_index(all, default_id, Some(lit)) {
            Ok(Some(i)) => {
                matched_literals += 1;
                let pos = add(&mut order, i);
                if valid_profile_name(lit) {
                    names.push((lit.to_string(), pos, 2));
                }
            }
            _ => {
                if valid_profile_name(lit) && !unmatched.iter().any(|u| u == lit) {
                    unmatched.push(lit.to_string());
                }
            }
        }
    }

    // 4. Multi only when something explicit must be generated.
    if explicit.is_empty() && matched_literals == 0 {
        return Ok(MultiOutcome::Single { unmatched });
    }
    if order.len() > MAX_ACCOUNTS {
        return Err(format!(
            "{AWS_TOO_MANY_ACCOUNTS}: one terraform command may use at most {MAX_ACCOUNTS} AWS accounts ({} requested)",
            order.len()
        ));
    }

    // 5. Levels 3–4: label, then linked profile name. A name already taken by a
    // higher level is dropped; a name two accounts share on the same level is
    // dropped for both, with a warning.
    let mut warnings: Vec<String> = Vec::new();
    for level in [3u8, 4u8] {
        let mut cands: Vec<(String, usize)> = Vec::new();
        for (pos, &i) in order.iter().enumerate() {
            let a = &all[i];
            let raw = if level == 3 {
                Some(a.account_label.as_str())
            } else {
                a.profile_name.as_deref()
            };
            if let Some(n) = raw.map(str::trim).filter(|n| valid_profile_name(n)) {
                cands.push((n.to_string(), pos));
            }
        }
        for (n, pos) in &cands {
            if names.iter().any(|(m, _, _)| m == n) {
                continue;
            }
            let clash = cands.iter().any(|(m, p)| m == n && p != pos);
            if clash {
                let w = format!("AWS profile name \"{n}\" matches several accounts; it is not generated — use an explicit alias (\"{n}=<label>\")");
                if !warnings.contains(&w) {
                    warnings.push(w);
                }
                continue;
            }
            names.push((n.clone(), *pos, level));
        }
    }

    // 6. Every region that reaches the INI must pass the whitelist.
    let accounts: Vec<AwsRuntimeMetadata> = order.iter().map(|&i| all[i].clone()).collect();
    if let Some(bad) = accounts
        .iter()
        .find(|a| !crate::aws_sandbox::valid_aws_region(&a.region))
    {
        return Err(format!(
            "{AWS_INVALID_REGION}: account \"{}\" has an invalid region — fix it in Devdy → Settings → AWS",
            bad.account_label
        ));
    }

    names.sort_by_key(|(_, pos, level)| (*pos, *level));
    let profiles = names
        .into_iter()
        .map(|(name, index, _)| AwsMultiProfile { name, index })
        .collect();
    Ok(MultiOutcome::Multi(AwsMultiPlan {
        accounts,
        profiles,
        unmatched_profiles: unmatched,
        warnings,
    }))
}

/// `"mgmt" (111…) [default], "log" (222…)` for the approval prompt.
pub fn ask_suffix(plan: &AwsMultiPlan) -> String {
    let list: Vec<String> = plan
        .accounts
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let d = token::aws_display(a);
            if i == 0 {
                format!("{d} [default]")
            } else {
                d
            }
        })
        .collect();
    format!("as AWS accounts {}", list.join(", "))
}

/// `label(account id)` items for the audit line.
pub fn audit_accounts(plan: &AwsMultiPlan) -> Vec<String> {
    plan.accounts
        .iter()
        .map(
            |a| match a.account_id.as_deref().filter(|s| !s.is_empty()) {
                Some(id) => format!("{}({id})", a.account_label),
                None => a.account_label.clone(),
            },
        )
        .collect()
}

impl AwsMultiPlan {
    pub fn into_resp(self, grant: String, sandbox_region: Option<String>) -> AwsMultiResp {
        AwsMultiResp {
            grant,
            default_index: 0,
            sandbox_region,
            accounts: self
                .accounts
                .iter()
                .map(|a| AwsMultiAccount {
                    label: a.account_label.clone(),
                    account_id: a.account_id.clone(),
                    region: a.region.clone(),
                })
                .collect(),
            profiles: self.profiles,
            unmatched_profiles: self.unmatched_profiles,
            warnings: self.warnings,
        }
    }
}

// ---------------------------------------------------------------------------
// Clock
// ---------------------------------------------------------------------------

/// Wall-clock unix seconds. One process-wide source: [`mark_run_gone`] runs in
/// a `Drop` and cannot take an injected clock.
pub fn now() -> i64 {
    #[cfg(test)]
    {
        let t = test_clock::TEST_NOW.load(Ordering::SeqCst);
        if t != 0 {
            return t;
        }
    }
    chrono::Utc::now().timestamp()
}

/// Has more than `limit` seconds passed since `since`? A clock that went back
/// more than [`CLOCK_SKEW`] before `since` counts as expired (fail-closed); a
/// smaller backwards step counts as no time passed.
fn expired(now: i64, since: i64, limit: i64) -> bool {
    if now < since - CLOCK_SKEW {
        return true;
    }
    now - since > limit
}

#[cfg(test)]
pub(crate) mod test_clock {
    use std::sync::atomic::{AtomicI64, Ordering};

    /// 0 = use the real clock.
    pub(crate) static TEST_NOW: AtomicI64 = AtomicI64::new(0);
    /// Tests that move [`TEST_NOW`] (and every test that creates grants, whose
    /// timestamps it would skew) hold this for their whole duration.
    pub(crate) static CLOCK_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    pub(crate) fn set_test_now(t: i64) {
        TEST_NOW.store(t, Ordering::SeqCst);
    }

    pub(crate) fn advance_test_now(secs: i64) {
        let cur = TEST_NOW.load(Ordering::SeqCst);
        let base = if cur == 0 {
            chrono::Utc::now().timestamp()
        } else {
            cur
        };
        TEST_NOW.store(base + secs, Ordering::SeqCst);
    }

    /// Resets the clock when dropped (also when a test panics).
    pub(crate) struct ClockReset;
    impl Drop for ClockReset {
        fn drop(&mut self) {
            set_test_now(0);
        }
    }
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

/// One multi-account terraform command's right to mint creds. No secret.
#[derive(Debug, Clone)]
pub struct AwsGrant {
    pub run_id: String,
    pub project_id: String,
    /// Devdy account ids (`aws_accounts.id`), indexed by `aws_account_index`.
    pub account_ids: Vec<String>,
    pub created_at: i64,
    /// When the run was first seen gone. Once set, never cleared (a resumed run
    /// does not revive the grants of a terraform from its previous life).
    pub run_gone_at: Option<i64>,
}

pub(crate) fn aws_grants() -> &'static Mutex<HashMap<String, AwsGrant>> {
    static GRANTS: OnceLock<Mutex<HashMap<String, AwsGrant>>> = OnceLock::new();
    GRANTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Per-connection state of `handle_connection`. Dropping it revokes every
/// grant created on the connection, whichever way the connection ends.
pub struct ConnState {
    grants: Vec<String>,
}

impl ConnState {
    pub fn new() -> Self {
        Self { grants: Vec::new() }
    }
}

impl Default for ConnState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ConnState {
    fn drop(&mut self) {
        if self.grants.is_empty() {
            return;
        }
        let mut map = aws_grants().lock().unwrap_or_else(|e| e.into_inner());
        for g in &self.grants {
            map.remove(g);
        }
    }
}

/// Create a grant and tie it to `conn` in ONE synchronous step (no `.await`):
/// a grant is either not created yet or already owned by the connection, so a
/// processing future dropped at any await point never orphans one. Call after
/// the last `.await` of the request.
pub fn register_grant(
    conn: &mut ConnState,
    run_id: &str,
    project_id: &str,
    account_ids: Vec<String>,
) -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let grant = hex::encode(bytes);
    let entry = AwsGrant {
        run_id: run_id.to_string(),
        project_id: project_id.to_string(),
        account_ids,
        created_at: now(),
        run_gone_at: None,
    };
    aws_grants()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(grant.clone(), entry);
    conn.grants.push(grant.clone());
    grant
}

/// The run ended: start the grace window of every grant it holds. Called from
/// `BrokerRunGuard::drop` after the run map lock is released (never holds both
/// locks). Never panics; a poisoned map is still marked.
pub fn mark_run_gone(run_id: &str) {
    let t = now();
    let mut map = aws_grants().lock().unwrap_or_else(|e| e.into_inner());
    for g in map.values_mut() {
        if g.run_id == run_id && g.run_gone_at.is_none() {
            g.run_gone_at = Some(t);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::sync::Notify;

    static GATES: Mutex<Option<HashMap<String, Arc<Notify>>>> = Mutex::new(None);

    /// Make the next `aws_cred` for `account_id` wait on the returned `Notify`
    /// right before it resolves creds (after the grant mutex is released).
    pub(crate) fn gate(account_id: &str) -> Arc<Notify> {
        let n = Arc::new(Notify::new());
        GATES
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(account_id.into(), n.clone());
        n
    }

    pub(super) async fn before_resolve(account_id: &str) {
        let n = GATES
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|m| m.remove(account_id));
        if let Some(n) = n {
            n.notified().await;
        }
    }
}

// ---------------------------------------------------------------------------
// aws_cred
// ---------------------------------------------------------------------------

/// Serve one `credential_process` request: `aws_grant` + `aws_account_index` →
/// short-lived creds. No policy, no prompt (the command was approved when the
/// grant was made). Fail-closed on every check; reasons carry no secret.
pub async fn process_cred(
    req: &BrokerRequest,
    db: &Db,
    resolver: &dyn ApproverResolver,
    app: Option<&AppHandle>,
) -> BrokerResponse {
    let session_ended = || {
        format!("{AWS_MULTI_SESSION}: credential session ended (the terraform command finished)")
    };
    let deny = |run: &str, label: &str, reason: String| {
        audit::audit_request(
            run,
            "terraform-aws",
            &["cred".into(), label.into()],
            "deny",
            Some(&reason),
        );
        BrokerResponse::deny(reason)
    };
    let Some(grant_id) = req.aws_grant.as_deref().filter(|g| !g.is_empty()) else {
        return deny("?", "?", session_ended());
    };

    // Phase A: which run holds the grant. Poisoned map → deny (fail-closed).
    let run_id = {
        let Ok(map) = aws_grants().lock() else {
            return deny("?", "?", session_ended());
        };
        match map.get(grant_id) {
            Some(g) => g.run_id.clone(),
            None => return deny("?", "?", session_ended()),
        }
    };
    // Phase B: the `runs` lock, taken and released before the grant lock again.
    let live_project = resolver.run_project(&run_id);

    // Phase C: every check under one short grant lock; copy what is needed out.
    let checked: Result<(String, String), String> = (|| {
        let Ok(mut map) = aws_grants().lock() else {
            return Err(session_ended());
        };
        let t = now();
        let Some(g) = map.get_mut(grant_id) else {
            return Err(session_ended());
        };
        if g.project_id != req.project_id {
            return Err(format!(
                "{AWS_MULTI_SESSION}: credential session belongs to another project"
            ));
        }
        let Some(account_id) = req
            .aws_account_index
            .and_then(|i| g.account_ids.get(i))
            .cloned()
        else {
            return Err(format!("{AWS_MULTI_SESSION}: unknown account index"));
        };
        if expired(t, g.created_at, GRANT_MAX_AGE) {
            map.remove(grant_id);
            return Err(format!(
                "{AWS_MULTI_SESSION}: credential session too old — run the terraform command again"
            ));
        }
        if live_project.as_deref() != Some(g.project_id.as_str()) && g.run_gone_at.is_none() {
            // Fallback in case the guard's Drop hook did not run.
            g.run_gone_at = Some(t);
        }
        if let Some(gone) = g.run_gone_at {
            if expired(t, gone, RUN_GONE_GRACE) {
                map.remove(grant_id);
                return Err(format!(
                    "{AWS_MULTI_SESSION}: run ended — the credential session is closed"
                ));
            }
        }
        Ok((g.run_id.clone(), account_id))
    })();
    let (run_id, account_id) = match checked {
        Ok(v) => v,
        Err(reason) => return deny(&run_id, "?", reason),
    };

    // The account must still be enabled for the project.
    let accounts = match token::aws_accounts_for(db, &req.project_id).await {
        Ok(a) => a,
        Err(_) => return deny(&run_id, "?", "AWS credential resolve error".into()),
    };
    let Some(meta) = accounts.into_iter().find(|a| a.id == account_id) else {
        return deny(
            &run_id,
            "?",
            format!("{AWS_MULTI_SESSION}: the AWS account is no longer enabled for this project"),
        );
    };
    let label = meta.account_label.clone();

    #[cfg(test)]
    test_hooks::before_resolve(&account_id).await;

    // The grant mutex is not held here (never across an await).
    match token::resolve_aws_credentials_for_project(db, &req.project_id, Some(&account_id)).await {
        Ok(Some(c)) if c.access_key_id.is_some() && c.secret_access_key.is_some() => {
            audit::audit_request(
                &run_id,
                "terraform-aws",
                &["cred".into(), label],
                "allow",
                None,
            );
            BrokerResponse {
                decision: "allow".into(),
                aws_access_key_id: c.access_key_id,
                aws_secret_access_key: c.secret_access_key,
                aws_session_token: c.session_token,
                aws_expiration: c
                    .expires_at
                    .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                    .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
                ..Default::default()
            }
        }
        Ok(_) => {
            let reason = format!("AWS account \"{label}\": credential unavailable");
            deny(&run_id, &label, reason)
        }
        Err(e) => super::aws_resolve_error_deny_for(
            app,
            &req.project_id,
            &run_id,
            "terraform-aws",
            &["cred".into(), label.clone()],
            &e,
            Some(&label),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(
        id: &str,
        label: &str,
        acct: &str,
        profile: Option<&str>,
        region: &str,
    ) -> AwsRuntimeMetadata {
        AwsRuntimeMetadata {
            id: id.into(),
            account_label: label.into(),
            auth_method: "profile".into(),
            account_id: Some(acct.into()),
            arn: None,
            region: region.into(),
            profile_name: profile.map(Into::into),
        }
    }

    fn req(json: serde_json::Value) -> BrokerRequest {
        let mut v = serde_json::json!({"project_id": "p1", "tool": "terraform", "argv": ["plan"], "aws_multi": true});
        for (k, val) in json.as_object().unwrap() {
            v[k] = val.clone();
        }
        serde_json::from_value(v).unwrap()
    }

    fn two() -> Vec<AwsRuntimeMetadata> {
        vec![
            meta(
                "a1",
                "mgmt",
                "111111111111",
                Some("111111111111_malme-sso-ps-admin"),
                "ap-northeast-1",
            ),
            meta(
                "a2",
                "log",
                "222222222222",
                Some("chemico-log"),
                "ap-northeast-1",
            ),
        ]
    }

    fn multi(o: MultiOutcome) -> AwsMultiPlan {
        match o {
            MultiOutcome::Multi(p) => p,
            MultiOutcome::Single { .. } => panic!("expected multi"),
        }
    }

    fn names(p: &AwsMultiPlan) -> Vec<(String, usize)> {
        p.profiles
            .iter()
            .map(|x| (x.name.clone(), x.index))
            .collect()
    }

    #[test]
    fn profile_name_rules() {
        for ok in [
            "mgmt",
            "chemico-log-admin",
            "111111111111_malme-sso-ps-admin",
            "a.b@c+d",
            &"x".repeat(64),
        ] {
            assert!(valid_profile_name(ok), "{ok}");
        }
        for bad in [
            "",
            "default",
            "My Prod",
            "a]b",
            "a;b",
            "a\nb",
            "-x",
            &"x".repeat(65),
        ] {
            assert!(!valid_profile_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn explicit_env_names_in_priority_order() {
        let all = two();
        let p = multi(
            build_plan(
                &all,
                Some("a1"),
                &req(serde_json::json!({"aws_accounts": ["mgmt", "log"], "aws_profile_aliases": [{"profile": "chemico-log-admin", "account": "log"}]})),
            )
            .unwrap(),
        );
        assert_eq!(
            p.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["a1", "a2"]
        );
        assert_eq!(
            names(&p),
            vec![
                ("mgmt".into(), 0),
                ("111111111111_malme-sso-ps-admin".into(), 0),
                ("chemico-log-admin".into(), 1),
                ("log".into(), 1),
                ("chemico-log".into(), 1),
            ]
        );
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn none_when_no_env_and_no_match() {
        let all = two();
        match build_plan(
            &all,
            Some("a1"),
            &req(serde_json::json!({"aws_tf_profiles": ["nope", "My Prod", "default"]})),
        )
        .unwrap()
        {
            MultiOutcome::Single { unmatched } => assert_eq!(unmatched, vec!["nope".to_string()]),
            MultiOutcome::Multi(_) => panic!("expected single"),
        }
    }

    #[test]
    fn literal_match_enables_multi() {
        let all = two();
        let p = multi(
            build_plan(
                &all,
                Some("a1"),
                &req(serde_json::json!({"aws_tf_profiles": ["chemico-log", "other"]})),
            )
            .unwrap(),
        );
        assert_eq!(p.accounts.len(), 2);
        assert_eq!(p.unmatched_profiles, vec!["other".to_string()]);
        assert!(names(&p).contains(&("chemico-log".into(), 1)));
    }

    #[test]
    fn autogen_collision_drops_with_warning() {
        // Label of A equals the linked profile name of B.
        let all = vec![
            meta(
                "a1",
                "shared",
                "111111111111",
                Some("a-prof"),
                "ap-northeast-1",
            ),
            meta("a2", "b", "222222222222", Some("shared"), "ap-northeast-1"),
        ];
        let p = multi(
            build_plan(
                &all,
                Some("a1"),
                &req(serde_json::json!({"aws_accounts": ["a1", "a2"]})),
            )
            .unwrap(),
        );
        // Level 3 "shared" (A) wins over level 4 "shared" (B): no clash on one level.
        assert!(names(&p).contains(&("shared".into(), 0)));
        assert!(!names(&p).contains(&("shared".into(), 1)));
        // Same label on two accounts → dropped for both, warning.
        let all = vec![
            meta("a1", "dup", "111111111111", None, "ap-northeast-1"),
            meta("a2", "dup", "222222222222", None, "ap-northeast-1"),
        ];
        let p = multi(
            build_plan(
                &all,
                Some("a1"),
                &req(serde_json::json!({"aws_accounts": ["a1", "a2"]})),
            )
            .unwrap(),
        );
        assert!(names(&p).iter().all(|(n, _)| n != "dup"));
        assert_eq!(p.warnings.len(), 1);
    }

    #[test]
    fn deny_codes() {
        let all = two();
        let e = |j: serde_json::Value| build_plan(&all, Some("a1"), &req(j)).err().unwrap();
        assert!(e(serde_json::json!({"aws_accounts": ["mgmt", "nobody"]}))
            .starts_with(token::UNKNOWN_CLOUD_ACCOUNT));
        assert!(
            e(serde_json::json!({"aws_accounts": ["mgmt"], "aws_account": "log"}))
                .starts_with(AWS_ACCOUNT_CONFLICT)
        );
        assert!(e(serde_json::json!({"aws_accounts": ["mgmt"], "aws_profile_aliases": [{"profile": "default", "account": "log"}]})).starts_with(AWS_INVALID_PROFILE_NAME));
        assert!(e(serde_json::json!({"aws_accounts": ["mgmt"], "aws_profile_aliases": [{"profile": "a b", "account": "log"}]})).starts_with(AWS_INVALID_PROFILE_NAME));
        assert!(e(serde_json::json!({"aws_accounts": ["mgmt"], "aws_profile_aliases": [{"profile": "x", "account": "log"}, {"profile": "x", "account": "mgmt"}]}))
            .starts_with(AWS_PROFILE_CONFLICT));
        // Same account on both sides of DEVDY_AWS_ACCOUNT / first entry is fine.
        assert!(build_plan(
            &all,
            Some("a1"),
            &req(serde_json::json!({"aws_accounts": ["mgmt"], "aws_account": "111111111111"}))
        )
        .is_ok());
        let many: Vec<AwsRuntimeMetadata> = (0..9)
            .map(|i| {
                meta(
                    &format!("a{i}"),
                    &format!("l{i}"),
                    &format!("10000000000{i}"),
                    None,
                    "ap-northeast-1",
                )
            })
            .collect();
        let sels: Vec<String> = (0..9).map(|i| format!("l{i}")).collect();
        assert!(build_plan(
            &many,
            Some("a0"),
            &req(serde_json::json!({"aws_accounts": sels}))
        )
        .err()
        .unwrap()
        .starts_with(AWS_TOO_MANY_ACCOUNTS));
        let bad = vec![meta(
            "a1",
            "mgmt",
            "111111111111",
            None,
            "ap-1\ncredential_process = x",
        )];
        let err = build_plan(
            &bad,
            Some("a1"),
            &req(serde_json::json!({"aws_accounts": ["mgmt"]})),
        )
        .err()
        .unwrap();
        assert!(
            err.starts_with(AWS_INVALID_REGION)
                && err.contains("\"mgmt\"")
                && !err.contains("credential_process"),
            "{err}"
        );
    }

    #[test]
    fn default_follows_single_selector_without_env() {
        let all = two();
        let p = multi(
            build_plan(
                &all,
                Some("a1"),
                &req(serde_json::json!({"aws_account": "log", "aws_tf_profiles": ["mgmt"]})),
            )
            .unwrap(),
        );
        assert_eq!(p.accounts[0].id, "a2");
        assert!(ask_suffix(&p)
            .starts_with("as AWS accounts \"log\" (222222222222) [default], \"mgmt\""));
    }

    #[test]
    fn expiry_rules() {
        assert!(!expired(100, 100, 10));
        assert!(!expired(110, 100, 10));
        assert!(expired(111, 100, 10));
        // Small backwards step = no time passed; a large one = expired.
        assert!(!expired(41, 100, 10));
        assert!(expired(39, 100, 10));
    }
}
