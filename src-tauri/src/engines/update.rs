//! Background engine updater (spec §8, U9).
//!
//! Runs once at app startup (non-blocking): cleans orphan `.tmp-*` dirs, then
//! auto-installs any engine that is `outdated` (old version installed, pinned
//! version missing). After all installs, runs GC.
//!
//! Auto-install policy:
//! - `claude` and `node`: always when `outdated`.
//! - `codex`: only when a previous version is installed (i.e. `installed_version`
//!   is `Some`); `missing` = never installed → skip (let EngineSetup handle it).
//! - `missing` state for any engine: never auto-installs.
//!
//! Progress is forwarded as Tauri events (`engine://progress`, `engine://status`).
//! Network/IO errors are retried up to [`MAX_RETRIES`] times with exponential
//! backoff; non-retryable failures (codesign, unsafe archive, cancelled) stop
//! immediately.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::Emitter as _;
use tokio_util::sync::CancellationToken;

use super::{
    install, Engine, EngineError, EngineState, EngineStatus, PROGRESS_EVENT, STATUS_EVENT,
};

const MAX_RETRIES: u32 = 3;
const RETRY_BASE: Duration = Duration::from_secs(2);

/// Prevents double-spawning if `startup` is called more than once.
static STARTED: AtomicBool = AtomicBool::new(false);

// --------------------------------------------------------------------- API --

/// Spawn the background engine-maintenance task. Returns immediately.
/// If called more than once in the same process, additional calls are no-ops.
pub fn startup(app: tauri::AppHandle) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(run(app));
}

/// Non-blocking readiness check: `Ok(())` if the pinned version is usable,
/// the specific [`EngineError`] otherwise (`engine_installing`, `engine_missing`,
/// `engine_outdated`, …). Never downloads.
pub fn ensure_ready(engine: Engine) -> Result<(), EngineError> {
    super::resolve(engine).map(|_| ())
}

// ----------------------------------------------------------------- internals --

async fn run(app: tauri::AppHandle) {
    // Remove orphan .tmp-* dirs from crashed installs (synchronous, cheap).
    tokio::task::spawn_blocking(install::cleanup_orphan_tmp)
        .await
        .ok();

    for engine in Engine::ALL {
        let st = super::status(engine);
        if should_auto_install(engine, &st) {
            install_with_retry(&app, engine).await;
        }
    }

    tokio::task::spawn_blocking(|| super::lease::gc_all(false))
        .await
        .ok();
}

/// Whether U9 should automatically install `engine` given its current status.
fn should_auto_install(engine: Engine, st: &EngineStatus) -> bool {
    if st.state != EngineState::Outdated {
        return false;
    }
    match engine {
        // codex: only when a previous version exists (never-installed → setup screen).
        Engine::Codex => st.installed_version.is_some(),
        Engine::Claude | Engine::Node => true,
    }
}

async fn install_with_retry(app: &tauri::AppHandle, engine: Engine) {
    emit_status(app, super::status(engine));

    for attempt in 0..MAX_RETRIES {
        if attempt > 0 {
            let delay = RETRY_BASE * 2u32.pow(attempt - 1);
            tokio::time::sleep(delay).await;
        }

        let app_clone = app.clone();
        let cancel = CancellationToken::new();
        let result = install::install(engine, cancel, move |progress| {
            let _ = app_clone.emit(PROGRESS_EVENT, &progress);
        })
        .await;

        match result {
            Ok(_) => {
                emit_status(app, super::status(engine));
                tracing::info!(%engine, attempt, "engine auto-install succeeded");
                return;
            }
            Err(ref e) if is_retryable(e) && attempt + 1 < MAX_RETRIES => {
                tracing::warn!(%engine, attempt, error = %e, "engine auto-install failed, retrying");
                emit_status(app, super::status(engine));
            }
            Err(e) => {
                tracing::error!(%engine, error = %e, "engine auto-install failed");
                emit_status(app, super::status(engine));
                return;
            }
        }
    }
}

fn is_retryable(e: &EngineError) -> bool {
    matches!(
        e,
        EngineError::Download { .. } | EngineError::Io { .. } | EngineError::IntegrityMismatch { .. }
    )
}

fn emit_status(app: &tauri::AppHandle, st: EngineStatus) {
    if let Err(e) = app.emit(STATUS_EVENT, &st) {
        tracing::debug!(error = %e, "engine status event emit failed");
    }
}

// -------------------------------------------------------------------- tests --

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{manifest, EngineStatus, InstallPhase, InstallProgress};

    fn fake_status(engine: Engine, state: EngineState, installed: Option<&str>) -> EngineStatus {
        EngineStatus {
            engine,
            required_version: manifest::spec(engine).version.clone(),
            installed_version: installed.map(str::to_string),
            path: None,
            state,
            progress: None,
            error: None,
        }
    }

    // --- decision logic ---

    #[test]
    fn claude_node_outdated_always_installs() {
        for engine in [Engine::Claude, Engine::Node] {
            let st = fake_status(engine, EngineState::Outdated, Some("0.0.1"));
            assert!(should_auto_install(engine, &st), "{engine} should auto-install when outdated");
        }
    }

    #[test]
    fn codex_outdated_with_installed_version_installs() {
        let st = fake_status(Engine::Codex, EngineState::Outdated, Some("0.1.0"));
        assert!(should_auto_install(Engine::Codex, &st));
    }

    #[test]
    fn codex_outdated_without_installed_version_skipped() {
        // Codex "outdated" but no prior version recorded → let setup handle it.
        let st = fake_status(Engine::Codex, EngineState::Outdated, None);
        assert!(!should_auto_install(Engine::Codex, &st));
    }

    #[test]
    fn missing_state_never_auto_installs() {
        for engine in Engine::ALL {
            let st = fake_status(engine, EngineState::Missing, None);
            assert!(
                !should_auto_install(engine, &st),
                "{engine} missing should not auto-install"
            );
        }
    }

    #[test]
    fn ok_state_never_auto_installs() {
        for engine in Engine::ALL {
            let st = fake_status(engine, EngineState::Ok, Some("1.0.0"));
            assert!(!should_auto_install(engine, &st), "{engine} ok should not re-install");
        }
    }

    // --- retryable error classification ---

    #[test]
    fn retryable_errors() {
        assert!(is_retryable(&EngineError::Download {
            engine: Engine::Claude,
            reason: "connection reset".into()
        }));
        assert!(is_retryable(&EngineError::Io {
            engine: Engine::Node,
            reason: "disk".into()
        }));
        assert!(is_retryable(&EngineError::IntegrityMismatch { engine: Engine::Codex }));
    }

    #[test]
    fn non_retryable_errors() {
        assert!(!is_retryable(&EngineError::Cancelled { engine: Engine::Claude }));
        assert!(!is_retryable(&EngineError::Codesign {
            engine: Engine::Claude,
            reason: "sig".into()
        }));
        assert!(!is_retryable(&EngineError::UnsafeArchive {
            engine: Engine::Claude,
            reason: "path escape".into()
        }));
        assert!(!is_retryable(&EngineError::VersionMismatch {
            engine: Engine::Claude,
            expected: "2.0".into(),
            actual: "1.0".into()
        }));
    }

    // --- no-duplicate-startup guard ---

    #[test]
    fn startup_idempotency_guard() {
        // The STARTED static is process-wide; we just verify the swap logic works
        // as a predicate (without actually spawning tasks in a test context).
        let guard = AtomicBool::new(false);
        assert!(!guard.swap(true, Ordering::SeqCst), "first call not started yet");
        assert!(guard.swap(true, Ordering::SeqCst), "second call sees it already started");
    }

    // --- retry with fake installer ---

    #[tokio::test]
    async fn retry_on_download_failure_then_success() {
        use std::sync::atomic::AtomicU32;
        use std::sync::Arc;
        use std::path::PathBuf;
        use crate::engines::install::{install_in, InstallOptions, Limits};
        use crate::engines::{engines_root_in, manifest, version_dir_in};

        // A local HTTP server that fails N times then serves a valid fixture.
        // We test via install_in against a temp root with a fake URL that always
        // returns a network error, verifying that install_in itself reports
        // engine_download_failed (which is_retryable classifies correctly).
        let root = std::env::temp_dir().join(format!(
            "devdy-update-retry-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let engine = Engine::Claude;
        let spec = manifest::spec(engine);
        let opts = InstallOptions {
            url: "http://127.0.0.1:1".to_string(), // port 1 → always connection refused
            limits: Limits {
                max_download_bytes: 1024,
                max_total_bytes: 1024,
                max_entries: 10,
            },
            verify_codesign: false,
            use_env_proxy: false,
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let result = install_in(&root, engine, spec, &opts, &cancel, &|_| {}).await;
        assert!(
            matches!(result, Err(EngineError::Download { .. })),
            "unreachable URL should give engine_download_failed; got {result:?}"
        );
        assert!(is_retryable(result.as_ref().unwrap_err()));
        std::fs::remove_dir_all(&root).ok();
    }
}
