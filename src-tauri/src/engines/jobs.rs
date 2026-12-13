//! One install task per engine, shared by the UI ("Install" / "Cancel") and the
//! background updater: a second request for an engine that is already
//! installing joins the running task (same result, same cancel token) instead
//! of starting another, and "Cancel" reaches it whoever started it.
//!
//! Every finished install (ok, failed, cancelled) emits `engine://status`.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use tauri::Emitter as _;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{install, Engine, EngineError, PROGRESS_EVENT, STATUS_EVENT};

type Outcome = Result<PathBuf, EngineError>;

struct Job {
    id: u64,
    cancel: CancellationToken,
    done: watch::Receiver<Option<Outcome>>,
}

static JOBS: LazyLock<Mutex<HashMap<Engine, Job>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn jobs() -> std::sync::MutexGuard<'static, HashMap<Engine, Job>> {
    JOBS.lock().unwrap_or_else(|p| p.into_inner())
}

/// The running job of `engine`, or a new one running `start(cancel)`.
fn join_or_start<F, Fut>(engine: Engine, start: F) -> watch::Receiver<Option<Outcome>>
where
    F: FnOnce(CancellationToken) -> Fut,
    Fut: Future<Output = Outcome> + Send + 'static,
{
    let mut map = jobs();
    if let Some(job) = map.get(&engine) {
        return job.done.clone();
    }
    let cancel = CancellationToken::new();
    let (tx, done) = watch::channel(None);
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let fut = start(cancel.clone());
    map.insert(engine, Job { id, cancel, done: done.clone() });
    drop(map);
    tauri::async_runtime::spawn(async move {
        let outcome = fut.await;
        {
            let mut map = jobs();
            if map.get(&engine).is_some_and(|j| j.id == id) {
                map.remove(&engine);
            }
        }
        let _ = tx.send(Some(outcome));
    });
    done
}

async fn wait(engine: Engine, mut done: watch::Receiver<Option<Outcome>>) -> Outcome {
    match done.wait_for(Option::is_some).await {
        Ok(v) => v.clone().unwrap_or_else(|| unreachable!("waited for Some")),
        Err(_) => Err(EngineError::Io {
            engine,
            reason: "install task ended without a result".into(),
        }),
    }
}

/// Install `engine`'s pinned version, joining the install already running for
/// it if any. Progress goes to `engine://progress`; the end (any outcome) to
/// `engine://status`.
pub async fn install(app: &tauri::AppHandle, engine: Engine) -> Outcome {
    let app = app.clone();
    let done = join_or_start(engine, move |cancel| async move {
        let progress_app = app.clone();
        let outcome = install::install(engine, cancel, move |p| {
            let _ = progress_app.emit(PROGRESS_EVENT, &p);
        })
        .await;
        if let Err(e) = app.emit(STATUS_EVENT, &super::status(engine)) {
            tracing::debug!(error = %e, "engine status event emit failed");
        }
        outcome
    });
    wait(engine, done).await
}

/// Cancel `engine`'s running install, whoever started it. False when none runs.
pub fn cancel(engine: Engine) -> bool {
    match jobs().get(&engine) {
        Some(job) => {
            job.cancel.cancel();
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn a_second_request_joins_the_running_install_and_cancel_reaches_it() {
        // Node: no other test in this module starts a job for it.
        let engine = Engine::Node;
        let starts = Arc::new(AtomicUsize::new(0));
        let start = |starts: Arc<AtomicUsize>| {
            move |cancel: CancellationToken| async move {
                starts.fetch_add(1, Ordering::SeqCst);
                cancel.cancelled().await;
                Err(EngineError::Cancelled { engine: Engine::Node })
            }
        };
        let first = join_or_start(engine, start(starts.clone()));
        let second = join_or_start(engine, start(starts.clone()));
        assert!(jobs().contains_key(&engine));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(starts.load(Ordering::SeqCst), 1, "one task for both requests");

        assert!(cancel(engine));
        let (a, b) = tokio::join!(wait(engine, first), wait(engine, second));
        assert_eq!(a.unwrap_err().code(), "engine_cancelled");
        assert_eq!(b.unwrap_err().code(), "engine_cancelled");
        assert!(!jobs().contains_key(&engine));
        assert!(!cancel(engine), "nothing left to cancel");

        // Done: the next request starts a fresh task.
        let ok = join_or_start(engine, |_| async { Ok(PathBuf::from("/x")) });
        assert_eq!(wait(engine, ok).await.unwrap(), PathBuf::from("/x"));
    }
}
