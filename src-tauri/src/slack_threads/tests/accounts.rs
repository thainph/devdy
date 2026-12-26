//! Slack accounts: the one-time copy from MCP, merging, and token operations
//! racing each other or a job.

use super::*;
use crate::slack_threads::accounts::{list_rows, SlackAccount};

/// An `Env` of an app that still has its token in an MCP server (`mcp`:
/// server id → token, oldest first) and no account.
async fn before_upgrade(label: &str, mcp: &[(&str, &str)]) -> Env {
    let env = Env::new(label).await;
    env.seed_thread();
    sqlx::query("DELETE FROM slack_accounts")
        .execute(&env.db)
        .await
        .unwrap();
    env.vault().slack.clear();
    for (i, (id, token)) in mcp.iter().enumerate() {
        add_mcp(&env, id, token, i).await;
    }
    env
}

async fn add_mcp(env: &Env, id: &str, token: &str, n: usize) {
    sqlx::query(
        "INSERT INTO mcp_servers (id, name, transport, env_keys, created_at) \
         VALUES (?, ?, 'stdio', '[\"SLACK_MCP_XOXP_TOKEN\"]', ?)",
    )
    .bind(id)
    .bind(format!("name-{id}"))
    .bind(format!("2026-01-01T00:00:0{n}Z"))
    .execute(&env.db)
    .await
    .unwrap();
    env.vault().mcp.insert(id.into(), token.into());
}

impl Env {
    fn vault(&self) -> std::sync::MutexGuard<'_, FakeVault> {
        self.tokens.0.lock().unwrap()
    }

    /// The app started again on the same data and Keychain.
    fn restarted(&self) -> SlackThreadsState {
        let ctx = self.state.ctx();
        SlackThreadsState::new(SlackCtx::new(
            self.db.clone(),
            self.app_data.clone(),
            self.events.clone(),
            self.tokens.lookup(),
            (*ctx.http).clone(),
            self.engine.clone(),
        ))
    }

    fn team(&self, token: &str, team_id: &str, name: &str) {
        let url = format!("https://{}.slack.com/", name.to_lowercase());
        self.mock.with(|d| {
            d.teams
                .insert(token.into(), (team_id.into(), name.into(), url));
        });
    }

    fn revoke(&self, token: &str) {
        self.mock.with(|d| d.teams.remove(token));
    }

    async fn rows(&self) -> Vec<SlackAccount> {
        list_rows(&self.db).await.unwrap()
    }

    /// Tokens of the accounts, oldest first. Panics on one without a row.
    async fn row_tokens(&self) -> Vec<String> {
        let rows = self.rows().await;
        let v = self.vault();
        assert_eq!(
            rows.len(),
            v.slack.len(),
            "every token has a row and vice versa"
        );
        rows.iter().map(|r| v.slack[&r.id].clone()).collect()
    }

    async fn marked(&self) -> bool {
        crate::remote::get_setting(&self.db, "slack_accounts_imported")
            .await
            .is_some()
    }

    pub(super) fn hold_auth(&self, token: &str) -> (Arc<Notify>, Arc<Notify>) {
        let (started, release) = (Arc::<Notify>::default(), Arc::<Notify>::default());
        let hold = (token.to_string(), started.clone(), release.clone());
        self.mock.with(|d| d.auth_hold = Some(hold));
        (started, release)
    }
}

/// A thread an older version left unfinished runs on the copied token.
#[tokio::test]
async fn upgrade_copies_each_mcp_token_once_and_threads_keep_working() {
    let env = before_upgrade(
        "upgrade",
        &[
            ("m1", TOKEN),
            ("m2", TOKEN),
            ("m3", "nonsense"),
            ("m4", "xoxb-acme"),
        ],
    )
    .await;
    env.team("xoxb-acme", "T2", "Acme");
    sqlx::query(
        "INSERT INTO slack_threads (id, title, position, created_at, updated_at, thread_url, \
         fetch_status) VALUES ('old', 'Slack thread', 0, 'x', 'x', ?, 'translating')",
    )
    .bind(LINK)
    .execute(&env.db)
    .await
    .unwrap();

    let st = env.restarted();
    st.ctx().ensure_imported().await;
    let rows = env.rows().await;
    let shown: Vec<_> = rows
        .iter()
        .map(|r| (r.team_name.as_str(), r.verified, r.is_bot))
        .collect();
    assert_eq!(shown, [("name-m1", false, false), ("name-m4", false, true)]);
    assert_eq!(env.row_tokens().await, [TOKEN, "xoxb-acme"]);
    assert!(env.marked().await);
    st.startup_recover().await;
    let (id, api) = st.pop().unwrap();
    st.run_one(&id, api).await;
    assert_eq!(env.status("old").await.0, "ready");
    st.ctx().verify_pending().await;
    let rows = env.rows().await;
    assert_eq!(
        (rows[0].team_name.as_str(), rows[0].host.as_str()),
        ("Malme", "malme.slack.com")
    );
    assert_eq!(rows[0].user_name.as_deref(), Some("alice"));
    assert!(rows.iter().all(|r| r.verified));

    // Later starts copy nothing, not even a token added to MCP since; the MCP
    // side is as it was.
    add_mcp(&env, "m5", "xoxp-late", 5).await;
    env.restarted().ctx().ensure_imported().await;
    assert_eq!(env.row_tokens().await, [TOKEN, "xoxb-acme"]);
    assert_eq!(env.vault().mcp.len(), 5);
    let servers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mcp_servers")
        .fetch_one(&env.db)
        .await
        .unwrap();
    assert_eq!(servers, 5);
}

#[tokio::test]
async fn keychain_failure_during_the_copy_is_retried_at_the_next_start() {
    let env = before_upgrade("kcfail", &[("m1", TOKEN)]).await;
    for unreadable in [true, false] {
        env.vault().unreadable = unreadable;
        env.vault().unwritable = !unreadable;
        let st = env.restarted();
        st.ctx().ensure_imported().await;
        assert!(!env.marked().await);
        assert!(env.rows().await.is_empty());
        assert!(env.vault().slack.is_empty());
        assert_eq!(st.ctx().token_status().await.unwrap().state, "none");
    }
    env.vault().unwritable = false;
    env.restarted().ctx().ensure_imported().await;
    assert_eq!(env.row_tokens().await, [TOKEN]);
    assert!(env.marked().await);
}

#[tokio::test]
async fn one_unreadable_mcp_server_does_not_hold_back_the_others() {
    let servers = [
        ("m1", TOKEN),
        ("m2", "xoxp-locked"),
        ("m3", "xoxp-gone"),
        ("m4", "xoxp-gone"),
    ];
    let env = before_upgrade("locked", &servers).await;
    env.vault().mcp_locked = vec!["m2".into(), "m4".into()];
    let st = env.restarted();
    st.ctx().ensure_imported().await;
    assert_eq!(env.row_tokens().await, [TOKEN, "xoxp-gone"]);
    assert!(!env.marked().await);
    // Deleted before the copy is complete: neither its server nor another one
    // with the same token brings it back.
    let gone = env.rows().await.remove(1).id;
    st.ctx().delete_account(&gone).await.unwrap();
    env.restarted().ctx().ensure_imported().await;
    assert_eq!(env.row_tokens().await, [TOKEN]);
    assert!(!env.marked().await);

    env.vault().mcp_locked.clear();
    env.restarted().ctx().ensure_imported().await;
    assert_eq!(env.row_tokens().await, [TOKEN, "xoxp-locked"]);
    assert!(env.marked().await);
}

/// Killed after the Keychain write, before the rows.
#[tokio::test]
async fn copy_cut_short_starts_over_without_leftovers() {
    let env = before_upgrade("killed", &[("m1", TOKEN)]).await;
    env.vault().slack.insert("ghost".into(), TOKEN.into());
    env.restarted().ctx().ensure_imported().await;
    assert_eq!(env.row_tokens().await, [TOKEN]);
    assert!(!env.vault().slack.contains_key("ghost"));
}

/// A Keychain that can't be read later keeps rows and tokens, and the thread
/// gets the code that is retried at the next start.
#[tokio::test]
async fn unreadable_keychain_is_not_the_same_as_no_account() {
    let env = Env::new("kcread").await;
    env.seed_thread();
    env.state.ctx().ensure_imported().await;
    env.vault().unreadable = true;
    let id = env.add(LINK).await;
    assert_eq!(env.status(&id).await.0, "pending", "the job reports it");
    env.run(&id).await;
    assert_eq!(env.status(&id).await.1.as_deref(), Some("no_token"));
    let acc = env.rows().await.remove(0).id;
    for e in [
        env.state.ctx().test_account(&acc).await.unwrap_err(),
        env.state.ctx().delete_account(&acc).await.unwrap_err(),
        env.state.ctx().add_account(TOKEN).await.unwrap_err(),
    ] {
        assert_eq!(e.to_string(), "slack_error: credential storage unavailable");
    }
    env.vault().unreadable = false;
    assert_eq!(env.row_tokens().await, [TOKEN]);
    let st = env.restarted();
    st.startup_recover().await;
    st.run_one(&id, false).await;
    assert_eq!(env.status(&id).await.0, "ready");
}

#[tokio::test]
async fn offline_copy_is_verified_later() {
    let env = before_upgrade("offline", &[("m1", TOKEN), ("m2", "xoxp-acme")]).await;
    env.team("xoxp-acme", "T2", "Acme");
    env.mock
        .with(|d| d.auth_down = vec![TOKEN.into(), "xoxp-acme".into()]);
    env.state.ctx().verify_pending().await;
    assert!(env.marked().await);
    let acc = env.state.ctx().list_accounts().await.unwrap();
    assert!(acc
        .iter()
        .all(|a| !a.verified && a.missing_scopes.is_none()));
    let id = env.add(LINK).await;
    env.run(&id).await;
    assert_eq!(
        env.status(&id).await.1.as_deref(),
        Some("network"),
        "not a missing token"
    );
    env.mock.with(|d| d.auth_down.clear());
    env.state.refresh(&id).await.unwrap();
    env.run(&id).await;
    assert_eq!(env.status(&id).await.0, "ready");
    assert!(env.rows().await[0].verified);
}

#[tokio::test]
async fn two_tokens_of_one_workspace_become_one_account() {
    // Both work: the oldest stays. The oldest is revoked: the other one does.
    for (revoked, want) in [(false, "xoxp-first"), (true, "xoxp-second")] {
        let env = before_upgrade("merge", &[("m1", "xoxp-first"), ("m2", "xoxp-second")]).await;
        env.team("xoxp-first", "T1", "Malme");
        env.team("xoxp-second", "T1", "Malme");
        let ctx = env.state.ctx();
        let ids: Vec<_> = ctx
            .list_accounts()
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.id)
            .collect();
        // The first one was verified long ago.
        assert_eq!(ctx.test_account(&ids[0]).await.unwrap().id, ids[0]);
        if revoked {
            env.revoke("xoxp-first");
        }
        // Can't tell yet whether the first one still works: nothing is dropped.
        env.mock.with(|d| d.auth_down = vec!["xoxp-first".into()]);
        if !revoked {
            assert!(!ctx.test_account(&ids[1]).await.unwrap().verified);
            assert_eq!(env.rows().await.len(), 2);
        }
        env.mock.with(|d| d.auth_down.clear());
        let left = ctx.test_account(&ids[1]).await.unwrap();
        assert_eq!(left.id, ids[revoked as usize]);
        assert!(left.verified);
        assert_eq!(env.row_tokens().await, [want]);
    }
}

#[tokio::test]
async fn the_older_account_wins_when_it_is_verified_last() {
    let env = before_upgrade("merge2", &[("m1", "xoxp-first"), ("m2", "xoxp-second")]).await;
    env.team("xoxp-first", "T1", "Malme");
    env.team("xoxp-second", "T1", "Malme");
    let ctx = env.state.ctx();
    let ids: Vec<_> = ctx
        .list_accounts()
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.id)
        .collect();
    ctx.test_account(&ids[1]).await.unwrap();
    ctx.test_account(&ids[0]).await.unwrap();
    assert_eq!(env.row_tokens().await, ["xoxp-first"]);
}

#[tokio::test]
async fn adding_verifies_first_and_replaces_the_token_of_a_known_workspace() {
    let env = before_upgrade("add", &[("m1", TOKEN)]).await;
    let ctx = env.state.ctx();
    for (token, code) in [
        ("", "invalid_auth"),
        ("hello", "invalid_auth"),
        ("xoxp-a b", "invalid_auth"),
        ("xoxp-unknown", "invalid_auth"),
    ] {
        let e = ctx.add_account(token).await.unwrap_err();
        assert_eq!(e.code, code);
        assert!(!e.to_string().contains("xoxp"));
    }
    env.team("xoxp-new", "T1", "Malme");
    env.mock.with(|d| d.auth_down = vec!["xoxp-new".into()]);
    assert_eq!(
        ctx.add_account("xoxp-new").await.unwrap_err().code,
        "network"
    );
    env.mock.with(|d| d.auth_down.clear());
    assert_eq!(env.row_tokens().await, [TOKEN]);

    // Same workspace as the copied token, which nobody had checked yet.
    let old = env.rows().await.remove(0).id;
    let a = ctx.add_account(" xoxp-new\n").await.unwrap();
    assert_eq!(
        (a.id.as_str(), a.host.as_str()),
        (old.as_str(), "malme.slack.com")
    );
    assert_eq!(a.missing_scopes, Some(vec!["chat:write".to_string()]));
    assert!(!serde_json::to_string(&a).unwrap().contains("xoxp"));
    assert_eq!(env.row_tokens().await, ["xoxp-new"]);
    // Another workspace is another account.
    env.team("xoxb-acme", "T2", "Acme");
    let b = ctx.add_account("xoxb-acme").await.unwrap();
    assert!(b.is_bot && b.id != a.id);
    assert_eq!(ctx.token_status().await.unwrap().state, "multiple");
    assert_eq!(
        ctx.test_account("nope").await.unwrap_err().code,
        "not_found"
    );
    assert_eq!(
        ctx.delete_account("nope").await.unwrap_err().code,
        "not_found"
    );
    ctx.delete_account(&b.id).await.unwrap();
    assert_eq!(env.row_tokens().await, ["xoxp-new"]);
}

#[tokio::test]
async fn failed_keychain_write_keeps_the_old_token() {
    let env = Env::new("unwritable").await;
    env.team("xoxp-new", "T1", "Malme");
    env.team("xoxp-acme", "T2", "Acme");
    let ctx = env.state.ctx();
    ctx.ensure_imported().await;
    env.vault().unwritable = true;
    for token in ["xoxp-new", "xoxp-acme"] {
        let e = ctx.add_account(token).await.unwrap_err();
        assert_eq!(e.to_string(), "slack_error: credential storage unavailable");
        assert_eq!(env.row_tokens().await, [TOKEN]);
    }
    let acc = env.rows().await.remove(0).id;
    let e = ctx.delete_account(&acc).await.unwrap_err();
    assert_eq!(e.to_string(), "slack_error: credential storage unavailable");
    assert_eq!(env.row_tokens().await, [TOKEN]);
    assert_eq!(ctx.token_status().await.unwrap().state, "ok");
}

#[tokio::test]
async fn slow_check_never_overwrites_a_newer_operation() {
    for delete in [true, false] {
        let env = Env::new("race").await;
        env.team("xoxp-slow", "T1", "Malme");
        env.team("xoxp-fast", "T1", "Malme");
        let ctx = env.state.ctx().clone();
        let acc = env.rows().await.remove(0).id;
        let (started, release) = env.hold_auth("xoxp-slow");
        let slow = tokio::spawn({
            let ctx = ctx.clone();
            async move { ctx.add_account("xoxp-slow").await }
        });
        started.notified().await;
        if delete {
            ctx.delete_account(&acc).await.unwrap();
        } else {
            ctx.add_account("xoxp-fast").await.unwrap();
        }
        release.notify_one();
        assert_eq!(slow.await.unwrap().unwrap_err().code, "superseded");
        let want: &[&str] = if delete { &[] } else { &["xoxp-fast"] };
        assert_eq!(env.row_tokens().await, want);
    }
}

#[tokio::test]
async fn testing_a_token_that_is_replaced_meanwhile_changes_nothing() {
    let env = Env::new("testrace").await;
    env.team("xoxp-new", "T1", "Malme");
    let ctx = env.state.ctx().clone();
    let acc = env.rows().await.remove(0).id;
    ctx.test_account(&acc).await.unwrap();
    let (started, release) = env.hold_auth(TOKEN);
    let test = tokio::spawn({
        let ctx = ctx.clone();
        async move { ctx.test_account(&acc).await }
    });
    started.notified().await;
    ctx.add_account("xoxp-new").await.unwrap();
    release.notify_one();
    assert_eq!(test.await.unwrap().unwrap_err().code, "superseded");
    assert_eq!(env.row_tokens().await, ["xoxp-new"]);
}

#[tokio::test]
async fn deleting_the_account_lets_the_running_job_finish() {
    let env = Env::new("delrun").await;
    env.seed_thread();
    let id = env.add(LINK).await;
    let acc = env.rows().await.remove(0).id;
    let (started, release) = env.hold_auth(TOKEN);
    let (st, pid) = (env.state.clone(), id.clone());
    let job = tokio::spawn(async move { st.run_one(&pid, false).await });
    started.notified().await;
    env.state.ctx().delete_account(&acc).await.unwrap();
    release.notify_one();
    job.await.unwrap();
    assert_eq!(env.status(&id).await.0, "ready");
    assert!(
        env.row_tokens().await.is_empty(),
        "the job does not bring it back"
    );
    // The next one has no token; what was saved stays.
    env.state.refresh(&id).await.unwrap();
    env.run(&id).await;
    assert_eq!(env.status(&id).await.1.as_deref(), Some("no_token"));
    let v = env.view(&id).await;
    assert_eq!(v.messages.len(), 3);
    assert!(v.messages.iter().all(|m| m.text_vi.is_some()));
}
