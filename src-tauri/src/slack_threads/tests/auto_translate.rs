//! The auto-translate setting and translating a thread on demand.

use super::*;

async fn set_auto(env: &Env, on: bool) {
    let v = if on { "true" } else { "false" };
    crate::remote::set_setting(&env.db, "slackAutoTranslate", v)
        .await
        .unwrap();
}

async fn untranslated(env: &Env, id: &str) -> i64 {
    store::get_summary(&env.db, id)
        .await
        .unwrap()
        .untranslated_count
}

impl Env {
    fn edit_reply(&self, text: &str) {
        let reply = self.msg("1789877290.000100", "U2", text);
        self.mock
            .with(|d| d.replies.get_mut(ROOT).unwrap()[0][1] = reply);
    }
}

#[tokio::test]
async fn off_leaves_a_ready_untranslated_thread() {
    let env = Env::new("auto-off").await;
    env.seed_thread();
    set_auto(&env, false).await;
    let id = env.add(LINK).await;
    env.run(&id).await;
    assert_eq!(env.status(&id).await, ("ready".into(), None, vec![]));
    assert_eq!(env.engine.calls(), 0);
    let v = env.view(&id).await;
    assert!(v
        .messages
        .iter()
        .all(|m| m.translate_status == "pending" && m.text_vi.is_none()));
    assert_eq!(v.summary.untranslated_count, 3);
    let seen = env.events.progress.lock().unwrap().clone();
    assert!(seen.iter().all(|p| p.status != "translating"));
    assert_eq!(seen.last().unwrap().phase, "done");

    // A restart fetches an unfinished thread again, and still translates nothing.
    sqlx::query("UPDATE slack_threads SET fetch_status = 'translating'")
        .execute(&env.db)
        .await
        .unwrap();
    env.state.startup_recover().await;
    env.run(&id).await;
    assert_eq!(env.status(&id).await.0, "ready");
    assert_eq!(env.engine.calls(), 0);
}

#[tokio::test]
async fn turning_it_off_keeps_translations_and_edits_show_the_new_original() {
    let env = Env::new("auto-edit").await;
    env.seed_thread();
    let id = env.add(LINK).await;
    env.run(&id).await;
    let before = env.view(&id).await;
    assert_eq!(before.summary.untranslated_count, 0);
    let calls = env.engine.calls();

    set_auto(&env, false).await;
    env.edit_reply("Something else now");
    env.state.refresh(&id).await.unwrap();
    env.run(&id).await;
    let v = env.view(&id).await;
    assert_eq!(v.messages[0].text_vi, before.messages[0].text_vi);
    assert_eq!(v.messages[2].text_vi, before.messages[2].text_vi);
    assert_eq!(v.messages[1].text_raw, "Something else now");
    assert_eq!(
        v.messages[1].text_vi, None,
        "not the translation of the old text"
    );
    assert_eq!(
        (v.summary.untranslated_count, env.engine.calls()),
        (1, calls)
    );

    // On again: nothing until the next refresh.
    set_auto(&env, true).await;
    assert_eq!(untranslated(&env, &id).await, 1);
    env.state.refresh(&id).await.unwrap();
    env.run(&id).await;
    assert_eq!(untranslated(&env, &id).await, 0);
    assert_eq!(env.engine.calls(), calls + 1);
}

#[tokio::test]
async fn translating_one_thread_asks_slack_for_nothing() {
    let env = Env::new("one").await;
    env.seed_thread();
    set_auto(&env, false).await;
    let id = env.add(LINK).await;
    env.run(&id).await;
    sqlx::query("UPDATE slack_threads SET warnings = '[\"translate_partial\",\"truncated\"]'")
        .execute(&env.db)
        .await
        .unwrap();
    let before = store::get_summary(&env.db, &id).await.unwrap();
    let requests = env.mock.requests("/").len();

    env.state.translate(&id).await.unwrap();
    env.run(&id).await;
    let v = env.view(&id).await;
    assert!(v.messages.iter().all(|m| m.text_vi.is_some()));
    assert_eq!(
        env.status(&id).await,
        ("ready".into(), None, vec!["truncated".into()])
    );
    assert_eq!(v.summary.untranslated_count, 0);
    assert_eq!(v.summary.fetched_at, before.fetched_at);
    assert_eq!(env.mock.requests("/").len(), requests);

    // Nothing left to do: no job at all.
    env.state.translate(&id).await.unwrap();
    assert!(env.state.pop().is_none());
    assert_eq!(
        env.state.translate("nope").await.unwrap_err().code,
        "not_found"
    );
}

#[tokio::test]
async fn retranslating_works_while_it_is_off() {
    let env = Env::new("retr-off").await;
    env.seed_thread();
    let id = env.add(LINK).await;
    env.run(&id).await;
    let calls = env.engine.calls();
    set_auto(&env, false).await;
    env.state.retranslate(&id).await.unwrap();
    env.run(&id).await;
    assert_eq!(env.engine.calls(), calls + 1);
    assert_eq!(untranslated(&env, &id).await, 0);
    // Only that once.
    env.edit_reply("Edited later");
    env.state.refresh(&id).await.unwrap();
    env.run(&id).await;
    assert_eq!(env.engine.calls(), calls + 1);
}

#[tokio::test]
async fn translation_asked_for_during_a_job_follows_it() {
    let env = Env::new("during").await;
    env.seed_thread();
    set_auto(&env, false).await;
    let id = env.add(LINK).await;
    let (pid, _) = env.state.pop().unwrap();
    let mode = env.state.take_mode(&pid);
    env.state.translate(&id).await.unwrap();
    job::run_job(env.state.ctx(), &pid, mode).await;
    assert_eq!(env.engine.calls(), 0);
    let replies = env.mock.requests("/api/conversations.replies").len();
    // What `run_one` does once the job is over.
    {
        let mut q = env.state.queue.lock().unwrap();
        q.running.remove(&id);
        assert_eq!(q.rerun.remove(&id), Some(false));
        let next = job::JobMode {
            translate_only: true,
            force_translate: true,
        };
        assert_eq!(q.modes.get(&id), Some(&next));
    }
    env.run(&id).await;
    assert_eq!(untranslated(&env, &id).await, 0);
    assert_eq!(
        env.mock.requests("/api/conversations.replies").len(),
        replies
    );
}

/// Requests for a thread waiting in the queue end up in one job that does all
/// of it; a thread whose fetch failed is fetched again first.
#[tokio::test]
async fn translation_of_an_unfetched_thread_fetches_it_too() {
    let env = Env::new("unfetched").await;
    env.seed_thread();
    set_auto(&env, false).await;
    let id = env.add(LINK).await;
    env.run(&id).await;
    for (queued, code) in [
        (true, None),
        (false, Some("network")),
        (false, Some("translate_failed")),
    ] {
        sqlx::query("UPDATE slack_messages SET text_vi = NULL, translate_status = 'pending'")
            .execute(&env.db)
            .await
            .unwrap();
        if queued {
            env.state.refresh(&id).await.unwrap();
        } else {
            store::set_requested_status(&env.db, &id, "error", code)
                .await
                .unwrap();
        }
        let replies = env.mock.requests("/api/conversations.replies").len();
        env.state.translate(&id).await.unwrap();
        env.run(&id).await;
        assert_eq!(env.status(&id).await.0, "ready");
        assert_eq!(untranslated(&env, &id).await, 0, "{code:?}");
        let fetched = env.mock.requests("/api/conversations.replies").len() - replies;
        assert_eq!(
            fetched,
            (code != Some("translate_failed")) as usize,
            "{code:?}"
        );
    }
}

/// Translation asked for while a fetch that then fails is running: the thread
/// is fetched again, and an error that stays is not covered up as `ready`.
#[tokio::test]
async fn translation_after_a_failed_fetch_does_not_hide_the_error() {
    for recovers in [false, true] {
        let env = Env::new("hide").await;
        env.seed_thread();
        set_auto(&env, false).await;
        let id = env.add(LINK).await;
        env.run(&id).await;
        env.state.refresh(&id).await.unwrap();
        env.state.ctx().auth_cache.clear();
        let down = json!({ "ok": false, "error": "thread_not_found" });
        env.mock.with(|d| d.replies_error = Some(down));
        let (started, release) = env.hold_auth(TOKEN);
        let (pid, api) = env.state.pop().unwrap();
        let st = env.state.clone();
        let running = tokio::spawn(async move { st.run_one(&pid, api).await });
        started.notified().await;
        env.state.translate(&id).await.unwrap();
        release.notify_one();
        running.await.unwrap();
        if recovers {
            env.mock.with(|d| d.replies_error = None);
        }
        let (next, api) = env.state.pop().unwrap();
        env.state.run_one(&next, api).await;
        let (status, code, _) = env.status(&id).await;
        if recovers {
            assert_eq!(
                (status.as_str(), untranslated(&env, &id).await),
                ("ready", 0)
            );
        } else {
            assert_eq!(
                (status.as_str(), code.as_deref()),
                ("error", Some("thread_not_found"))
            );
        }
    }
}
