//! Engine Manager — the shared contract for the managed `claude`, `codex` and
//! `node` binaries Devdy downloads into `~/.devdy/engines` (see
//! `.workspace/docs/03-design/engine-manager.md`).
//!
//! Devdy never uses a CLI or node installed on the machine: every spawn of an
//! engine goes through [`resolve`], which hands back an [`EngineLease`] for the
//! exact version pinned in `src-tauri/engines.json` ([`manifest`]).
//!
//! Ownership (spec §14): this file's types are the frozen contract (U1).
//! `resolve`/`status` bodies, the lease registry and GC belong to U3
//! (`lease.rs`), install to U2 (`install.rs`), outdated/background update to U9
//! (`update.rs`). Change a public signature here only in coordination.

pub mod install;
pub mod jobs;
pub mod lease;
pub mod manifest;
pub mod update;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize, Serializer};

#[allow(unused_imports)] // contract API (.workspace/docs/03-design/engine-manager.md)
pub use manifest::{manifest, EngineSpec, Manifest, Source};
#[allow(unused_imports)] // contract API (.workspace/docs/03-design/engine-manager.md)
pub use lease::{disk_usage, gc, gc_all, EngineUsage, VersionUsage};

/// The only supported platform key (manifest `platform`). Apple Silicon only.
pub const PLATFORM: &str = "darwin-arm64";

/// Tauri event carrying [`InstallProgress`] payloads during an install.
pub const PROGRESS_EVENT: &str = "engine://progress";

/// Tauri event carrying [`EngineStatus`] payloads when an engine's state changes.
pub const STATUS_EVENT: &str = "engine://status";

/// Per-engine install lock file, under `<engines_root>/<engine>/` (`flock`).
pub const LOCK_FILE: &str = ".lock";
/// Prefix of in-progress download/extract dirs under `<engines_root>/<engine>/`;
/// orphans are removed at startup.
pub const TMP_PREFIX: &str = ".tmp-";
/// Inter-process lease directory inside a version dir; one file per lease
/// named `<app-pid>-<id>`.
pub const LEASES_DIR: &str = ".leases";
/// Timestamp file inside a version dir, touched on install and on each
/// resolve; GC only removes versions whose `last-used` is older than
/// [`GC_MIN_AGE_DAYS`].
pub const LAST_USED_FILE: &str = "last-used";
/// Minimum idle age before GC may delete a non-pinned, unleased version.
pub const GC_MIN_AGE_DAYS: u64 = 14;

// ----------------------------------------------------------------- Engine --

/// A managed engine. Serialized lowercase (`"claude"`, `"codex"`, `"node"`),
/// which is also its directory name under [`engines_root`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Claude,
    Codex,
    Node,
}

impl Engine {
    pub const ALL: [Engine; 3] = [Engine::Claude, Engine::Codex, Engine::Node];

    /// Stable lowercase id (`claude` / `codex` / `node`).
    pub fn as_str(self) -> &'static str {
        match self {
            Engine::Claude => "claude",
            Engine::Codex => "codex",
            Engine::Node => "node",
        }
    }

    /// Inverse of [`Engine::as_str`].
    #[allow(dead_code)] // contract API (.workspace/docs/03-design/engine-manager.md), not called yet
    pub fn parse(s: &str) -> Option<Engine> {
        Engine::ALL.into_iter().find(|e| e.as_str() == s)
    }

    /// Debug-build override env var: `DEVDY_ENGINE_OVERRIDE_{CLAUDE,CODEX,NODE}`.
    #[cfg(debug_assertions)]
    pub fn override_env_var(self) -> &'static str {
        match self {
            Engine::Claude => "DEVDY_ENGINE_OVERRIDE_CLAUDE",
            Engine::Codex => "DEVDY_ENGINE_OVERRIDE_CODEX",
            Engine::Node => "DEVDY_ENGINE_OVERRIDE_NODE",
        }
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ------------------------------------------------------------------ Error --

/// Engine failure. [`EngineError::code`] is the stable short code that the
/// desktop UI, Remote Control and the Conductor key on; `Display` is a human
/// message for logs/tooltips and never contains secrets (no env, no tokens).
///
/// Serializes as `{ "code": "...", "engine": "claude" | null, "message": "..." }`.
/// Remote sends only `code` + `engine` (never `message`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    // --- public codes (spec §6.1) -------------------------------------------
    /// The pinned version is not installed. UI offers "Install".
    #[error("{engine} {version} is not installed")]
    Missing { engine: Engine, version: String },
    /// Installed but unusable (bin missing / not executable / fails a check).
    /// UI offers "Reinstall".
    #[error("{engine} {version} is broken: {reason}")]
    Broken {
        engine: Engine,
        version: String,
        reason: String,
    },
    /// An install of the pinned version is in progress; retry when it ends.
    #[error("{engine} {version} is being installed")]
    Installing { engine: Engine, version: String },
    /// Only an older version is present; the pinned one must be downloaded
    /// (U9 starts it in the background).
    #[error("{engine} {installed} is outdated (need {required})")]
    Outdated {
        engine: Engine,
        installed: String,
        required: String,
    },
    /// Not macOS on Apple Silicon.
    #[error("engines are only supported on macOS Apple Silicon (this is {os}-{arch})")]
    UnsupportedPlatform { os: String, arch: String },
    /// Uninstall refused: a session (this app's or another build's) still holds
    /// a lease on the version. UI: stop the sessions, then retry.
    #[error("{engine} {version} is in use by a running session")]
    InUse { engine: Engine, version: String },

    // --- install / verify failures (U2) -------------------------------------
    #[error("{engine}: download failed: {reason}")]
    Download { engine: Engine, reason: String },
    #[error("{engine}: archive hash does not match the manifest")]
    IntegrityMismatch { engine: Engine },
    #[error("{engine}: code signature check failed: {reason}")]
    Codesign { engine: Engine, reason: String },
    #[error("{engine}: reports version {actual}, expected {expected}")]
    VersionMismatch {
        engine: Engine,
        expected: String,
        actual: String,
    },
    #[error("{engine}: archive rejected: {reason}")]
    UnsafeArchive { engine: Engine, reason: String },
    #[error("{engine}: install cancelled")]
    Cancelled { engine: Engine },
    #[error("{engine}: {reason}")]
    Io { engine: Engine, reason: String },
    /// `$HOME` unset, so the store location is unknown (code `engine_io`).
    #[error("HOME is not set")]
    NoHome,
    /// Embedded manifest invalid (should be impossible in a shipped build).
    #[error("{0}")]
    #[allow(dead_code)] // contract code `engine_manifest_invalid`
    Manifest(String),
}

impl EngineError {
    /// Stable short code; never rename an existing one.
    pub fn code(&self) -> &'static str {
        match self {
            EngineError::Missing { .. } => "engine_missing",
            EngineError::Broken { .. } => "engine_broken",
            EngineError::Installing { .. } => "engine_installing",
            EngineError::Outdated { .. } => "engine_outdated",
            EngineError::UnsupportedPlatform { .. } => "engine_unsupported_platform",
            EngineError::InUse { .. } => "engine_in_use",
            EngineError::Download { .. } => "engine_download_failed",
            EngineError::IntegrityMismatch { .. } => "engine_integrity_mismatch",
            EngineError::Codesign { .. } => "engine_codesign_failed",
            EngineError::VersionMismatch { .. } => "engine_version_mismatch",
            EngineError::UnsafeArchive { .. } => "engine_unsafe_archive",
            EngineError::Cancelled { .. } => "engine_cancelled",
            EngineError::Io { .. } | EngineError::NoHome => "engine_io",
            EngineError::Manifest(_) => "engine_manifest_invalid",
        }
    }

    /// The engine concerned, if any.
    pub fn engine(&self) -> Option<Engine> {
        match self {
            EngineError::Missing { engine, .. }
            | EngineError::Broken { engine, .. }
            | EngineError::Installing { engine, .. }
            | EngineError::Outdated { engine, .. }
            | EngineError::InUse { engine, .. }
            | EngineError::Download { engine, .. }
            | EngineError::IntegrityMismatch { engine }
            | EngineError::Codesign { engine, .. }
            | EngineError::VersionMismatch { engine, .. }
            | EngineError::UnsafeArchive { engine, .. }
            | EngineError::Cancelled { engine }
            | EngineError::Io { engine, .. } => Some(*engine),
            EngineError::UnsupportedPlatform { .. }
            | EngineError::NoHome
            | EngineError::Manifest(_) => None,
        }
    }

    /// `true` for failures of an install attempt (as opposed to "engine not
    /// ready" states). Callers outside the installer see these as `engine_broken`
    /// semantics: offer Retry / Reinstall.
    #[allow(dead_code)] // contract API (.workspace/docs/03-design/engine-manager.md), not called yet
    pub fn is_install_failure(&self) -> bool {
        matches!(
            self,
            EngineError::Download { .. }
                | EngineError::IntegrityMismatch { .. }
                | EngineError::Codesign { .. }
                | EngineError::VersionMismatch { .. }
                | EngineError::UnsafeArchive { .. }
                | EngineError::Cancelled { .. }
                | EngineError::Io { .. }
        )
    }
}

impl Serialize for EngineError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("EngineError", 3)?;
        st.serialize_field("code", self.code())?;
        st.serialize_field("engine", &self.engine())?;
        st.serialize_field("message", &self.to_string())?;
        st.end()
    }
}

// ----------------------------------------------------------------- Status --

/// Coarse engine state for the UI (serialized lowercase).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineState {
    /// Not determined yet (initial UI state while `status` runs).
    Checking,
    /// Pinned version installed and usable.
    Ok,
    /// Nothing usable installed.
    Missing,
    /// Only an older version installed.
    Outdated,
    /// Install of the pinned version in progress (see `progress`).
    Installing,
    /// Pinned version present but unusable.
    Broken,
    /// Anything else (unsupported platform, last install failed…); see `error`.
    Error,
}

/// Install phase reported in [`InstallProgress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallPhase {
    Downloading,
    Verifying,
    Extracting,
    Finalizing,
}

/// Progress payload; emitted on [`PROGRESS_EVENT`] and embedded in
/// [`EngineStatus::progress`] while installing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub engine: Engine,
    pub version: String,
    pub phase: InstallPhase,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// Snapshot for Settings → Engines, EngineSetup and Remote `engines.status`.
/// Serialized camelCase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub engine: Engine,
    /// Version pinned by this build's manifest.
    pub required_version: String,
    /// Best installed version (the pinned one if present, else the newest).
    pub installed_version: Option<String>,
    /// Absolute path of the usable binary (only when `state == Ok`).
    /// Desktop only — Remote must not forward it.
    pub path: Option<PathBuf>,
    pub state: EngineState,
    pub progress: Option<InstallProgress>,
    /// [`EngineError::code`] when `state` is `Broken` or `Error`.
    pub error: Option<String>,
}

impl EngineStatus {
    fn base(engine: Engine, state: EngineState) -> Self {
        EngineStatus {
            engine,
            required_version: manifest::spec(engine).version.clone(),
            installed_version: None,
            path: None,
            state,
            progress: None,
            error: None,
        }
    }
}

// ------------------------------------------------------------------ Lease --

/// Keeps a version pinned while held; releasing happens in its `Drop`.
///
/// U3 implements this (in-process refcount + `<version>/.leases/<pid>-<id>`
/// file). The object must stay alive for as long as **any process spawned
/// from the lease** runs — runs, parked warm sidecars (until real exit),
/// login, translate, model/usage probes.
pub trait LeaseGuard: Send + Sync + fmt::Debug {
    /// The descriptor holding the lease's shared `flock`, which a spawned
    /// process inherits (see [`EngineLease::lock_fd`]). `None`: nothing to pass.
    fn lock_fd(&self) -> Option<std::os::fd::RawFd> {
        None
    }
}

/// A resolved engine: absolute paths for one exact version, plus a guard that
/// keeps GC from deleting that version until every clone is dropped.
///
/// Cheap to clone (the guard is shared). Hold it next to the child process
/// handle and drop it only after the process has exited.
#[derive(Debug, Clone)]
pub struct EngineLease {
    pub engine: Engine,
    /// Exact version (directory name), or [`DEV_OVERRIDE_VERSION`].
    pub version: String,
    /// Version directory (`~/.devdy/engines/<engine>/<version>`), or the
    /// override binary's parent dir.
    pub root: PathBuf,
    /// Absolute path of the executable.
    pub bin: PathBuf,
    /// Absolute dirs to prepend to the engine's `PATH` (codex: `rg`). Never
    /// add node's dir to a run's `PATH` (spec §6.2).
    pub extra_path: Vec<PathBuf>,
    /// Held for its `Drop` (releases the lease).
    #[allow(dead_code)]
    guard: Option<Arc<dyn LeaseGuard>>,
}

/// `version` reported by a lease built from `DEVDY_ENGINE_OVERRIDE_*`.
pub const DEV_OVERRIDE_VERSION: &str = "dev-override";

impl EngineLease {
    /// Build a lease for an installed version from manifest paths. `guard`
    /// is `None` only for unguarded views (`status`) and tests.
    pub fn from_spec(
        engine: Engine,
        spec: &EngineSpec,
        version_dir: PathBuf,
        guard: Option<Arc<dyn LeaseGuard>>,
    ) -> Self {
        EngineLease {
            engine,
            version: spec.version.clone(),
            bin: version_dir.join(spec.bin_rel()),
            extra_path: spec
                .extra_path_rel()
                .into_iter()
                .map(|p| version_dir.join(p))
                .collect(),
            root: version_dir,
            guard,
        }
    }

    /// `true` when this lease came from a debug override (no GC protection).
    #[allow(dead_code)] // contract API (.workspace/docs/03-design/engine-manager.md), not called yet
    pub fn is_dev_override(&self) -> bool {
        self.version == DEV_OVERRIDE_VERSION
    }

    /// Whether a guard is attached (false for overrides and `status` views).
    #[allow(dead_code)] // contract API (.workspace/docs/03-design/engine-manager.md), not called yet
    pub fn is_guarded(&self) -> bool {
        self.guard.is_some()
    }

    /// The `O_CLOEXEC` descriptor that holds this lease's shared `flock`, for a
    /// spawner to hand to its child (`runs::sidecar::inherit_lease_fds`): the
    /// lock lives on the open file description, so it stays held while any
    /// process keeps a copy — the app can die and the version stays leased
    /// until the process tree that runs it is gone. Valid only while `self` is.
    pub fn lock_fd(&self) -> Option<std::os::fd::RawFd> {
        self.guard.as_ref().and_then(|g| g.lock_fd())
    }
}

// ------------------------------------------------------------------ Paths --

/// `~/.devdy/engines` — the store shared by every Devdy build (dev and release
/// resolve their own pinned versions, so they never step on each other).
/// Created by the installer with mode 0700.
pub fn engines_root() -> Result<PathBuf, EngineError> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or(EngineError::NoHome)?;
    Ok(engines_root_in(Path::new(&home)))
}

/// [`engines_root`] under an explicit home (tests).
pub fn engines_root_in(home: &Path) -> PathBuf {
    home.join(".devdy").join("engines")
}

/// `<root>/<engine>` — holds version dirs, [`LOCK_FILE`] and `.tmp-*`.
pub fn engine_dir_in(root: &Path, engine: Engine) -> PathBuf {
    root.join(engine.as_str())
}

/// `<root>/<engine>/<version>`. A version dir exists **only** after a fully
/// verified install was atomically renamed into place, so existence means
/// "complete" (but still check the bin — see `Broken`).
pub fn version_dir_in(root: &Path, engine: Engine, version: &str) -> PathBuf {
    engine_dir_in(root, engine).join(version)
}

/// [`version_dir_in`] under [`engines_root`].
#[allow(dead_code)] // contract API (.workspace/docs/03-design/engine-manager.md), not called yet
pub fn version_dir(engine: Engine, version: &str) -> Result<PathBuf, EngineError> {
    Ok(version_dir_in(&engines_root()?, engine, version))
}

// --------------------------------------------------------------- Platform --

/// Whether `p` is a regular, executable file (Unix execute bit set).
pub fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// `Ok` only on macOS + aarch64; otherwise `engine_unsupported_platform`.
pub fn check_platform() -> Result<(), EngineError> {
    platform_check(std::env::consts::OS, std::env::consts::ARCH)
}

fn platform_check(os: &str, arch: &str) -> Result<(), EngineError> {
    if os == "macos" && arch == "aarch64" {
        Ok(())
    } else {
        Err(EngineError::UnsupportedPlatform {
            os: os.into(),
            arch: arch.into(),
        })
    }
}

// ------------------------------------------------------------- Dev override --

/// Debug builds only: absolute binary from `DEVDY_ENGINE_OVERRIDE_<ENGINE>`.
/// Always `None` in release builds.
pub fn dev_override(engine: Engine) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        let v = std::env::var_os(engine.override_env_var())?;
        let p = PathBuf::from(v);
        if p.is_absolute() {
            return Some(p);
        }
        tracing::warn!(
            var = engine.override_env_var(),
            "engine override must be absolute; ignored"
        );
        None
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = engine;
        None
    }
}

fn override_lease(engine: Engine, bin: PathBuf) -> EngineLease {
    EngineLease {
        engine,
        version: DEV_OVERRIDE_VERSION.into(),
        root: bin.parent().map(Path::to_path_buf).unwrap_or_default(),
        bin,
        extra_path: Vec::new(),
        guard: None,
    }
}

// ------------------------------------------------------------ resolve/status --

/// Resolve the engine pinned by this build's manifest into a lease.
///
/// Order: [`check_platform`] → debug [`dev_override`] → the pinned version dir.
///
/// - only ever returns the **exact** manifest version, never another one and
///   never a system binary;
/// - `engine_installing` while an install holds the engine lock and the pinned
///   version is not usable yet;
/// - `engine_outdated` when only older versions exist, `engine_missing` when
///   none; `engine_broken` when the version dir exists but `bin` is missing
///   or not executable;
/// - on success: registers an in-process + on-disk lease (guard attached),
///   touches [`LAST_USED_FILE`];
/// - synchronous and cheap (a few `stat`s) — never downloads.
pub fn resolve(engine: Engine) -> Result<EngineLease, EngineError> {
    check_platform()?;
    if let Some(bin) = dev_override(engine) {
        return Ok(override_lease(engine, bin));
    }
    resolve_in(&engines_root()?, engine)
}

/// [`resolve`] against an explicit store root (no platform/override checks).
pub fn resolve_in(root: &Path, engine: Engine) -> Result<EngineLease, EngineError> {
    lease::resolve_spec_in(root, engine, manifest::spec(engine))
}

/// Current status of one engine (never fails; problems become `state`).
///
/// The checks of [`resolve`] without taking a lease: `installing` while an
/// install holds the lock, `outdated` with `installed_version` = newest older
/// version, `broken` / `error` with `error` = the code. `progress` and the
/// last install failure are filled by the installer side (U2 / U9).
pub fn status(engine: Engine) -> EngineStatus {
    if let Err(e) = check_platform() {
        let mut st = EngineStatus::base(engine, EngineState::Error);
        st.error = Some(e.code().into());
        return st;
    }
    if let Some(bin) = dev_override(engine) {
        let mut st = EngineStatus::base(engine, EngineState::Ok);
        st.installed_version = Some(DEV_OVERRIDE_VERSION.into());
        st.path = Some(bin);
        return st;
    }
    match engines_root() {
        Ok(root) => status_in(&root, engine),
        Err(e) => {
            let mut st = EngineStatus::base(engine, EngineState::Error);
            st.error = Some(e.code().into());
            st
        }
    }
}

/// [`status`] against an explicit store root (no platform/override checks).
pub fn status_in(root: &Path, engine: Engine) -> EngineStatus {
    match lease::inspect(root, engine, manifest::spec(engine)) {
        Ok(lease) => {
            let mut st = EngineStatus::base(engine, EngineState::Ok);
            st.installed_version = Some(lease.version);
            st.path = Some(lease.bin);
            st
        }
        Err(e) => {
            let state = match &e {
                EngineError::Missing { .. } => EngineState::Missing,
                EngineError::Broken { .. } => EngineState::Broken,
                EngineError::Installing { .. } => EngineState::Installing,
                EngineError::Outdated { .. } => EngineState::Outdated,
                _ => EngineState::Error,
            };
            let mut st = EngineStatus::base(engine, state);
            match &e {
                EngineError::Broken { version, .. } => st.installed_version = Some(version.clone()),
                EngineError::Outdated { installed, .. } => {
                    st.installed_version = Some(installed.clone())
                }
                _ => {}
            }
            if matches!(state, EngineState::Broken | EngineState::Error) {
                st.error = Some(e.code().into());
            }
            st
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devdy-engines-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn engine_ids_roundtrip() {
        for e in Engine::ALL {
            assert_eq!(Engine::parse(e.as_str()), Some(e));
            assert_eq!(serde_json::to_value(e).unwrap(), e.as_str());
        }
        assert_eq!(Engine::parse("gemini"), None);
        assert_eq!(
            Engine::Codex.override_env_var(),
            "DEVDY_ENGINE_OVERRIDE_CODEX"
        );
    }

    #[test]
    fn error_codes_and_serialization() {
        let e = EngineError::Missing {
            engine: Engine::Claude,
            version: "1.0.0".into(),
        };
        assert_eq!(e.code(), "engine_missing");
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["code"], "engine_missing");
        assert_eq!(v["engine"], "claude");
        assert!(v["message"].as_str().unwrap().contains("not installed"));

        let p = EngineError::UnsupportedPlatform {
            os: "macos".into(),
            arch: "x86_64".into(),
        };
        assert_eq!(p.code(), "engine_unsupported_platform");
        assert_eq!(
            serde_json::to_value(&p).unwrap()["engine"],
            serde_json::Value::Null
        );
        assert!(!p.is_install_failure());
        assert!(EngineError::IntegrityMismatch {
            engine: Engine::Node
        }
        .is_install_failure());
    }

    #[test]
    fn platform_gate() {
        assert!(platform_check("macos", "aarch64").is_ok());
        for (os, arch) in [
            ("macos", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86_64"),
        ] {
            assert_eq!(
                platform_check(os, arch).unwrap_err().code(),
                "engine_unsupported_platform"
            );
        }
    }

    #[test]
    fn store_layout() {
        let root = engines_root_in(Path::new("/Users/x"));
        assert_eq!(root, PathBuf::from("/Users/x/.devdy/engines"));
        assert_eq!(
            version_dir_in(&root, Engine::Codex, "0.177.4"),
            PathBuf::from("/Users/x/.devdy/engines/codex/0.177.4")
        );
    }

    #[test]
    fn resolve_missing_broken_ok() {
        let root = tmp_root("resolve");
        let spec = manifest::spec(Engine::Codex);
        assert_eq!(
            resolve_in(&root, Engine::Codex).unwrap_err().code(),
            "engine_missing"
        );
        assert_eq!(status_in(&root, Engine::Codex).state, EngineState::Missing);

        let dir = version_dir_in(&root, Engine::Codex, &spec.version);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            resolve_in(&root, Engine::Codex).unwrap_err().code(),
            "engine_broken"
        );
        let st = status_in(&root, Engine::Codex);
        assert_eq!(
            (st.state, st.error.as_deref()),
            (EngineState::Broken, Some("engine_broken"))
        );

        let bin = dir.join("bin/codex");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let lease = resolve_in(&root, Engine::Codex).unwrap();
        assert_eq!(lease.bin, bin);
        assert_eq!(lease.root, dir);
        assert_eq!(lease.extra_path, vec![dir.join("codex-path")]);
        assert_eq!(lease.version, spec.version);
        assert!(lease.is_guarded() && !lease.is_dev_override());
        let st = status_in(&root, Engine::Codex);
        assert_eq!(st.state, EngineState::Ok);
        assert_eq!(st.path, Some(bin));

        let v = serde_json::to_value(&st).unwrap();
        assert_eq!(v["requiredVersion"], spec.version.as_str());
        assert_eq!(v["state"], "ok");
        drop(lease);
        std::fs::remove_dir_all(root).ok();
    }
}
