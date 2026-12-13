//! Version leases, the real `resolve`/`status` checks, and GC of old versions
//! (spec §5, `docs/engine-manager.md` "Lease semantics").
//!
//! A lease pins one `<engines_root>/<engine>/<version>` dir in two ways:
//! - in this process: [`REGISTRY`] counts live guards per version dir;
//! - across processes (dev and release builds share the store): a file
//!   `<version>/.leases/<pid>-<id>`, created when the guard is made and removed
//!   when its last clone drops. A file whose pid is no longer alive is expired.
//!
//! GC deletes a version only when it is not this build's pin, has no live lease
//! and its `last-used` is older than [`GC_MIN_AGE_DAYS`] (age skipped by
//! "Clean up old versions", leases never). It holds the engine's `.lock` while
//! it works and renames a version out of place before checking its leases one
//! last time, so a resolve racing it either lands its lease file before the
//! rename (GC sees it and puts the version back) or fails to (the version is
//! already gone and the resolve reports it missing).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::{
    engine_dir_in, engines_root, manifest, version_dir_in, Engine, EngineError, EngineLease,
    EngineSpec, LeaseGuard, GC_MIN_AGE_DAYS, LAST_USED_FILE, LEASES_DIR, LOCK_FILE, TMP_PREFIX,
};

// --------------------------------------------------------------- registry --

/// Live guards per version dir, in this process.
static REGISTRY: LazyLock<Mutex<HashMap<PathBuf, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn registry() -> std::sync::MutexGuard<'static, HashMap<PathBuf, usize>> {
    REGISTRY.lock().unwrap_or_else(|p| p.into_inner())
}

/// Guards this process holds on `version_dir` (0 when none).
pub fn live_in_process(version_dir: &Path) -> usize {
    registry().get(version_dir).copied().unwrap_or(0)
}

/// The guard behind an [`EngineLease`]: one registry slot + one lease file,
/// both released when the last clone of the lease drops.
#[derive(Debug)]
struct FileLease {
    version_dir: PathBuf,
    file: PathBuf,
}

impl LeaseGuard for FileLease {}

impl Drop for FileLease {
    fn drop(&mut self) {
        {
            let mut reg = registry();
            if let Some(n) = reg.get_mut(&self.version_dir) {
                *n -= 1;
                if *n == 0 {
                    reg.remove(&self.version_dir);
                }
            }
        }
        if let Err(e) = fs::remove_file(&self.file) {
            if e.kind() != io::ErrorKind::NotFound {
                tracing::warn!(file = %self.file.display(), error = %e, "engine lease file not removed");
            }
        }
    }
}

/// Take a lease on an existing version dir. Fails (`NotFound`) when the dir
/// is gone — never recreates it.
fn acquire(version_dir: &Path) -> io::Result<Arc<FileLease>> {
    let leases = version_dir.join(LEASES_DIR);
    match fs::create_dir(&leases) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let file = leases.join(format!("{}-{id}", std::process::id()));
    OpenOptions::new().write(true).create(true).truncate(true).open(&file)?;
    *registry().entry(version_dir.to_path_buf()).or_insert(0) += 1;
    Ok(Arc::new(FileLease {
        version_dir: version_dir.to_path_buf(),
        file,
    }))
}

// ------------------------------------------------------------ lease files --

/// Whether `pid` names a live process (`kill(pid, 0)`; `EPERM` = alive, owned
/// by someone else). Pid 0 / out of range are never alive.
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 only checks for existence and permission.
    let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
    r == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn lease_pid(name: &str) -> Option<u32> {
    name.split_once('-')?.0.parse().ok()
}

/// Lease files in `version_dir` whose owner process is alive.
pub fn live_lease_files(version_dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(version_dir.join(LEASES_DIR)) else {
        return Vec::new();
    };
    rd.filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_str()
                .and_then(lease_pid)
                .is_some_and(pid_alive)
        })
        .map(|e| e.path())
        .collect()
}

/// In-process guards or a live lease file from any process.
pub fn is_leased(version_dir: &Path) -> bool {
    live_in_process(version_dir) > 0 || !live_lease_files(version_dir).is_empty()
}

// -------------------------------------------------------------- last-used --

fn unix_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Record a use now (best effort: a failure only makes GC see it older).
pub fn touch_last_used(version_dir: &Path) {
    let path = version_dir.join(LAST_USED_FILE);
    let r = fs::write(&path, format!("{}\n", unix_secs(SystemTime::now())));
    if let Err(e) = r {
        tracing::warn!(file = %path.display(), error = %e, "engine last-used not updated");
    }
}

/// Last use as unix seconds: the `last-used` content, else its mtime, else the
/// version dir's mtime.
pub fn last_used(version_dir: &Path) -> Option<u64> {
    let path = version_dir.join(LAST_USED_FILE);
    if let Some(s) = fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Some(s);
    }
    fs::metadata(&path)
        .or_else(|_| fs::metadata(version_dir))
        .and_then(|m| m.modified())
        .ok()
        .map(unix_secs)
}

// ------------------------------------------------------------ engine lock --

/// `flock` on `<engine>/.lock`, released on drop (the fd closes).
#[derive(Debug)]
pub struct EngineLock {
    _file: File,
}

fn flock(file: &File, op: libc::c_int) -> io::Result<bool> {
    // SAFETY: `file` owns a valid fd for the duration of the call.
    if unsafe { libc::flock(file.as_raw_fd(), op | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(false)
    } else {
        Err(e)
    }
}

/// Exclusive engine lock without waiting: `None` when someone else holds it
/// (an install, or another process's GC). Creates the engine dir + lock file.
pub fn try_lock_engine(root: &Path, engine: Engine) -> io::Result<Option<EngineLock>> {
    let dir = engine_dir_in(root, engine);
    fs::create_dir_all(&dir)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))?;
    Ok(flock(&file, libc::LOCK_EX)?.then_some(EngineLock { _file: file }))
}

/// Whether some process holds the engine lock (an install in progress). A
/// missing lock file means nobody does.
pub fn lock_held(root: &Path, engine: Engine) -> bool {
    let Ok(file) = File::open(engine_dir_in(root, engine).join(LOCK_FILE)) else {
        return false;
    };
    // A shared probe so concurrent probes don't see each other.
    matches!(flock(&file, libc::LOCK_SH), Ok(false))
}

// ---------------------------------------------------------------- resolve --

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Numeric dotted-version order (`0.177.4` < `0.178.0`); non-numeric parts
/// compare as text after numbers.
fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |s: &str| -> Vec<(u64, String)> {
        s.split(['.', '-', '+'])
            .map(|p| match p.parse::<u64>() {
                Ok(n) => (n, String::new()),
                Err(_) => (u64::MAX, p.to_string()),
            })
            .collect()
    };
    key(a).cmp(&key(b))
}

/// Installed version dir names of `engine` (no dotfiles / `.tmp-*`).
pub fn installed_versions(root: &Path, engine: Engine) -> Vec<String> {
    let Ok(rd) = fs::read_dir(engine_dir_in(root, engine)) else {
        return Vec::new();
    };
    let mut v: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    v.sort_by(|a, b| cmp_versions(a, b));
    v
}

/// The checks of `resolve` without taking a lease: the unguarded lease for
/// `spec` in `root`, or why it can't be used.
pub fn inspect(root: &Path, engine: Engine, spec: &EngineSpec) -> Result<EngineLease, EngineError> {
    let dir = version_dir_in(root, engine, &spec.version);
    let lease = EngineLease::from_spec(engine, spec, dir, None);
    let present = lease.root.is_dir();
    if present && is_executable(&lease.bin) {
        return Ok(lease);
    }
    if lock_held(root, engine) {
        return Err(EngineError::Installing {
            engine,
            version: spec.version.clone(),
        });
    }
    if present {
        return Err(EngineError::Broken {
            engine,
            version: spec.version.clone(),
            reason: "binary missing or not executable".into(),
        });
    }
    let older = installed_versions(root, engine)
        .into_iter()
        .filter(|v| cmp_versions(v, &spec.version).is_lt())
        .next_back();
    Err(match older {
        Some(installed) => EngineError::Outdated {
            engine,
            installed,
            required: spec.version.clone(),
        },
        None => EngineError::Missing {
            engine,
            version: spec.version.clone(),
        },
    })
}

/// `resolve` for `spec` in `root`: [`inspect`], then a guarded lease (file +
/// registry) and a `last-used` touch. The bin is checked again once the lease
/// file exists, so a version another process's GC removed meanwhile is never
/// handed out.
pub fn resolve_spec_in(
    root: &Path,
    engine: Engine,
    spec: &EngineSpec,
) -> Result<EngineLease, EngineError> {
    let unguarded = inspect(root, engine, spec)?;
    let guard = match acquire(&unguarded.root) {
        Ok(g) => g,
        // Removed between the check and the lease.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return inspect(root, engine, spec),
        Err(e) => {
            return Err(EngineError::Io {
                engine,
                reason: format!("cannot take a lease: {e}"),
            })
        }
    };
    if !is_executable(&unguarded.bin) {
        drop(guard);
        return Err(inspect(root, engine, spec).err().unwrap_or(EngineError::Missing {
            engine,
            version: spec.version.clone(),
        }));
    }
    touch_last_used(&unguarded.root);
    Ok(EngineLease::from_spec(
        engine,
        spec,
        unguarded.root,
        Some(guard as Arc<dyn LeaseGuard>),
    ))
}

// --------------------------------------------------------------------- GC --

/// What one version takes on disk, for Settings → Engines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionUsage {
    pub version: String,
    pub bytes: u64,
    /// This build's pinned version.
    pub pinned: bool,
    /// A live lease (this process or another) holds it.
    pub leased: bool,
    /// Last use, unix seconds.
    pub last_used: Option<u64>,
}

impl VersionUsage {
    /// Counted as "in use" (pinned or leased) rather than "old".
    pub fn in_use(&self) -> bool {
        self.pinned || self.leased
    }
}

/// Disk usage of one engine: versions in use vs old ones GC may reclaim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineUsage {
    pub engine: Engine,
    pub in_use_bytes: u64,
    pub old_bytes: u64,
    pub versions: Vec<VersionUsage>,
}

/// Size of a tree, not following symlinks.
fn tree_size(p: &Path) -> u64 {
    let Ok(m) = fs::symlink_metadata(p) else {
        return 0;
    };
    if !m.is_dir() {
        return m.len();
    }
    fs::read_dir(p)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| tree_size(&e.path())).sum())
        .unwrap_or(0)
}

/// [`disk_usage`] for one engine in `root`, with `pinned` as this build's pin.
pub fn engine_usage_in(root: &Path, engine: Engine, pinned: &str) -> EngineUsage {
    let versions: Vec<VersionUsage> = installed_versions(root, engine)
        .into_iter()
        .map(|version| {
            let dir = version_dir_in(root, engine, &version);
            VersionUsage {
                bytes: tree_size(&dir),
                pinned: version == pinned,
                leased: is_leased(&dir),
                last_used: last_used(&dir),
                version,
            }
        })
        .collect();
    let (used, old): (Vec<&VersionUsage>, Vec<&VersionUsage>) =
        versions.iter().partition(|v| v.in_use());
    EngineUsage {
        engine,
        in_use_bytes: used.iter().map(|v| v.bytes).sum(),
        old_bytes: old.iter().map(|v| v.bytes).sum(),
        versions,
    }
}

/// Disk usage of every engine in the store (pins from this build's manifest).
pub fn disk_usage() -> Result<Vec<EngineUsage>, EngineError> {
    let root = engines_root()?;
    Ok(Engine::ALL
        .into_iter()
        .map(|e| engine_usage_in(&root, e, &manifest::spec(e).version))
        .collect())
}

/// GC knobs.
#[derive(Debug, Clone, Copy)]
pub struct GcOptions {
    /// Skip the `last-used` age rule ("Clean up old versions"); leases and the
    /// pin are still respected.
    pub force_age: bool,
    /// Reference time for the age rule.
    pub now: SystemTime,
}

impl GcOptions {
    pub fn new(force_age: bool) -> Self {
        GcOptions {
            force_age,
            now: SystemTime::now(),
        }
    }
}

fn old_enough(dir: &Path, opts: &GcOptions) -> bool {
    if opts.force_age {
        return true;
    }
    let min_age = Duration::from_secs(GC_MIN_AGE_DAYS * 24 * 60 * 60);
    let cutoff = unix_secs(opts.now).saturating_sub(min_age.as_secs());
    last_used(dir).is_none_or(|t| t < cutoff)
}

/// GC one engine in `root`, never touching `pinned`. Returns bytes freed.
/// Skips the engine (0) while someone else holds its lock.
pub fn gc_in(
    root: &Path,
    engine: Engine,
    pinned: &str,
    opts: GcOptions,
) -> Result<u64, EngineError> {
    let io_err = |e: io::Error| EngineError::Io {
        engine,
        reason: format!("gc: {e}"),
    };
    if !engine_dir_in(root, engine).is_dir() {
        return Ok(0);
    }
    let Some(_lock) = try_lock_engine(root, engine).map_err(io_err)? else {
        tracing::debug!(%engine, "engine gc skipped: lock held");
        return Ok(0);
    };
    let mut freed = 0;
    for version in installed_versions(root, engine) {
        if version == pinned {
            continue;
        }
        let dir = version_dir_in(root, engine, &version);
        if is_leased(&dir) || !old_enough(&dir, &opts) {
            continue;
        }
        // Out of place first: a resolve that races us can no longer create a
        // lease file in it, and one that already did shows up below.
        let doomed = engine_dir_in(root, engine).join(format!(
            "{TMP_PREFIX}gc-{version}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        if let Err(e) = fs::rename(&dir, &doomed) {
            tracing::warn!(%engine, version, error = %e, "engine gc: rename failed");
            continue;
        }
        if is_leased(&doomed) || live_in_process(&dir) > 0 {
            // We hold the lock, so nothing can have recreated `dir`.
            fs::rename(&doomed, &dir).map_err(io_err)?;
            continue;
        }
        let bytes = tree_size(&doomed);
        match fs::remove_dir_all(&doomed) {
            Ok(()) => {
                freed += bytes;
                tracing::info!(%engine, version, bytes, "engine gc: removed old version");
            }
            Err(e) => tracing::warn!(%engine, version, error = %e, "engine gc: remove failed"),
        }
    }
    Ok(freed)
}

/// GC one engine of the real store (age rule applies). Bytes freed.
pub fn gc(engine: Engine) -> Result<u64, EngineError> {
    gc_in(
        &engines_root()?,
        engine,
        &manifest::spec(engine).version,
        GcOptions::new(false),
    )
}

/// GC every engine (startup / after install with `force_age = false`; the
/// "Clean up old versions" button with `true`). Bytes freed.
pub fn gc_all(force_age: bool) -> Result<u64, EngineError> {
    let root = engines_root()?;
    let opts = GcOptions::new(force_age);
    let mut freed = 0;
    for e in Engine::ALL {
        freed += gc_in(&root, e, &manifest::spec(e).version, opts)?;
    }
    Ok(freed)
}

#[cfg(test)]
fn write(p: &Path, s: &str) {
    fs::write(p, s).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{status_in, EngineState};
    use std::os::unix::fs::PermissionsExt;

    fn tmp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devdy-lease-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn spec_v(version: &str) -> EngineSpec {
        let mut s = manifest::spec(Engine::Codex).clone();
        s.version = version.into();
        s
    }

    /// Install a fake version (executable bin) and return its dir.
    fn install(root: &Path, spec: &EngineSpec) -> PathBuf {
        let dir = version_dir_in(root, Engine::Codex, &spec.version);
        let bin = dir.join(spec.bin_rel());
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        write(&bin, "#!/bin/sh\n");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    fn lease_files(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir.join(LEASES_DIR))
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect())
            .unwrap_or_default()
    }

    fn set_age_days(dir: &Path, days: u64) {
        let t = unix_secs(SystemTime::now()) - days * 24 * 3600;
        write(&dir.join(LAST_USED_FILE), &format!("{t}\n"));
    }

    /// After dropping a lock: a process another test forks meanwhile shares
    /// the lock fd until it execs, so allow it a moment to go.
    fn retry<T>(mut f: impl FnMut() -> Option<T>) -> T {
        for _ in 0..200 {
            if let Some(v) = f() {
                return v;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("condition not reached");
    }

    fn dead_pid() -> u32 {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let pid = c.id();
        c.wait().unwrap();
        pid
    }

    #[test]
    fn refcount_and_lease_file_follow_the_last_clone() {
        let root = tmp_root("refcount");
        let spec = spec_v("1.0.0");
        let dir = install(&root, &spec);
        let a = resolve_spec_in(&root, Engine::Codex, &spec).unwrap();
        assert!(a.is_guarded());
        assert_eq!(live_in_process(&dir), 1);
        assert_eq!(lease_files(&dir).len(), 1);
        let name = lease_files(&dir)[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(&format!("{}-", std::process::id())));
        assert!(last_used(&dir).is_some(), "last-used touched");

        let b = resolve_spec_in(&root, Engine::Codex, &spec).unwrap();
        assert_eq!(live_in_process(&dir), 2);
        assert_eq!(lease_files(&dir).len(), 2);

        let a2 = a.clone();
        drop(a);
        assert_eq!(live_in_process(&dir), 2, "a clone still holds it");
        drop(a2);
        assert_eq!(live_in_process(&dir), 1);
        assert_eq!(lease_files(&dir).len(), 1);
        drop(b);
        assert_eq!(live_in_process(&dir), 0);
        assert!(lease_files(&dir).is_empty());
        assert!(!is_leased(&dir));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn dead_pid_leases_are_ignored() {
        let root = tmp_root("deadpid");
        let dir = install(&root, &spec_v("1.0.0"));
        fs::create_dir_all(dir.join(LEASES_DIR)).unwrap();
        write(&dir.join(LEASES_DIR).join(format!("{}-1", dead_pid())), "");
        write(&dir.join(LEASES_DIR).join("garbage"), "");
        write(&dir.join(LEASES_DIR).join("0-1"), "");
        assert!(!is_leased(&dir));
        // Our own pid (alive) from a file alone counts, like another app's.
        write(&dir.join(LEASES_DIR).join(format!("{}-999", std::process::id())), "");
        assert!(is_leased(&dir));
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(0));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn gc_respects_pin_leases_and_age() {
        let root = tmp_root("gc");
        let pinned = spec_v("3.0.0");
        let pinned_dir = install(&root, &pinned);
        set_age_days(&pinned_dir, 100);
        let old = install(&root, &spec_v("1.0.0"));
        set_age_days(&old, 30);
        let recent = install(&root, &spec_v("2.0.0"));
        set_age_days(&recent, 1);
        let leased_spec = spec_v("1.5.0");
        let leased_dir = install(&root, &leased_spec);
        let lease = resolve_spec_in(&root, Engine::Codex, &leased_spec).unwrap();
        set_age_days(&leased_dir, 30);
        // Another (live) app's lease on an old version.
        let other = install(&root, &spec_v("1.2.0"));
        set_age_days(&other, 30);
        fs::create_dir_all(other.join(LEASES_DIR)).unwrap();
        write(&other.join(LEASES_DIR).join("1-1"), ""); // launchd: always alive

        let old_bytes = tree_size(&old);
        let freed = retry(|| {
            let n = gc_in(&root, Engine::Codex, "3.0.0", GcOptions::new(false)).unwrap();
            (n > 0).then_some(n)
        });
        assert_eq!(freed, old_bytes);
        assert!(!old.exists(), "old, unleased, not pinned → removed");
        assert!(pinned_dir.exists() && recent.exists() && leased_dir.exists() && other.exists());

        // force_age: recent goes, leases still hold.
        retry(|| (gc_in(&root, Engine::Codex, "3.0.0", GcOptions::new(true)).unwrap() > 0).then_some(()));
        assert!(!recent.exists());
        assert!(pinned_dir.exists() && leased_dir.exists() && other.exists());

        drop(lease);
        retry(|| (gc_in(&root, Engine::Codex, "3.0.0", GcOptions::new(true)).unwrap() > 0).then_some(()));
        assert!(!leased_dir.exists(), "released → collectable");
        assert!(other.exists() && pinned_dir.exists());
        // No leftovers of the rename dance.
        assert!(!fs::read_dir(engine_dir_in(&root, Engine::Codex))
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(TMP_PREFIX)));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn gc_skips_while_the_engine_lock_is_held() {
        let root = tmp_root("gclock");
        let old = install(&root, &spec_v("1.0.0"));
        let lock = retry(|| try_lock_engine(&root, Engine::Codex).unwrap());
        assert!(try_lock_engine(&root, Engine::Codex).unwrap().is_none());
        assert_eq!(gc_in(&root, Engine::Codex, "9.0.0", GcOptions::new(true)).unwrap(), 0);
        assert!(old.exists());
        drop(lock);
        retry(|| (gc_in(&root, Engine::Codex, "9.0.0", GcOptions::new(true)).unwrap() > 0).then_some(()));
        assert!(!old.exists());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn two_apps_with_different_pins_share_the_store() {
        let root = tmp_root("twoapps");
        let dev = spec_v("2.0.0");
        let rel = spec_v("1.0.0");
        let dev_dir = install(&root, &dev);
        let rel_dir = install(&root, &rel);
        set_age_days(&dev_dir, 60);
        set_age_days(&rel_dir, 60);

        // Each resolves its own pin, never the other's.
        let dev_lease = resolve_spec_in(&root, Engine::Codex, &dev).unwrap();
        let rel_lease = resolve_spec_in(&root, Engine::Codex, &rel).unwrap();
        assert_eq!((dev_lease.version.as_str(), rel_lease.version.as_str()), ("2.0.0", "1.0.0"));

        // Each app's GC (force) keeps the other's version while it is leased…
        gc_in(&root, Engine::Codex, "2.0.0", GcOptions::new(true)).unwrap();
        gc_in(&root, Engine::Codex, "1.0.0", GcOptions::new(true)).unwrap();
        assert!(dev_dir.exists() && rel_dir.exists());
        // …and, unforced, while it was used recently (resolve touched it).
        drop(rel_lease);
        gc_in(&root, Engine::Codex, "2.0.0", GcOptions::new(false)).unwrap();
        assert!(rel_dir.exists(), "used recently by the other app");
        drop(dev_lease);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn resolve_reports_each_state() {
        let root = tmp_root("states");
        let spec = spec_v("2.0.0");
        let code = |root: &Path| resolve_spec_in(root, Engine::Codex, &spec).unwrap_err().code();

        assert_eq!(code(&root), "engine_missing");
        // Only a newer one (another app's pin): still missing.
        install(&root, &spec_v("3.0.0"));
        assert_eq!(code(&root), "engine_missing");
        // An older one: outdated.
        install(&root, &spec_v("1.9.0"));
        match resolve_spec_in(&root, Engine::Codex, &spec).unwrap_err() {
            EngineError::Outdated { installed, required, .. } => {
                assert_eq!((installed.as_str(), required.as_str()), ("1.9.0", "2.0.0"))
            }
            e => panic!("{e:?}"),
        }
        // An install holding the lock.
        let lock = retry(|| try_lock_engine(&root, Engine::Codex).unwrap());
        assert!(lock_held(&root, Engine::Codex));
        assert_eq!(code(&root), "engine_installing");
        drop(lock);
        retry(|| (!lock_held(&root, Engine::Codex)).then_some(()));
        // Version dir without its bin.
        let dir = version_dir_in(&root, Engine::Codex, "2.0.0");
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(code(&root), "engine_broken");
        install(&root, &spec);
        let lease = resolve_spec_in(&root, Engine::Codex, &spec).unwrap();
        assert!(lease.is_guarded());
        // Usable beats a held lock (installs never overwrite a present version).
        let lock = retry(|| try_lock_engine(&root, Engine::Codex).unwrap());
        assert!(resolve_spec_in(&root, Engine::Codex, &spec).is_ok());
        drop(lock);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn status_maps_states_without_leasing() {
        let root = tmp_root("status");
        let spec = manifest::spec(Engine::Node);
        let st = status_in(&root, Engine::Node);
        assert_eq!(st.state, EngineState::Missing);
        let old = version_dir_in(&root, Engine::Node, "1.0.0");
        fs::create_dir_all(&old).unwrap();
        let st = status_in(&root, Engine::Node);
        assert_eq!((st.state, st.installed_version.as_deref()), (EngineState::Outdated, Some("1.0.0")));
        let lock = retry(|| try_lock_engine(&root, Engine::Node).unwrap());
        assert_eq!(status_in(&root, Engine::Node).state, EngineState::Installing);
        drop(lock);
        retry(|| (!lock_held(&root, Engine::Node)).then_some(()));
        let dir = version_dir_in(&root, Engine::Node, &spec.version);
        let bin = dir.join(spec.bin_rel());
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        write(&bin, "#!/bin/sh\n");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let st = status_in(&root, Engine::Node);
        assert_eq!((st.state, st.path.as_deref()), (EngineState::Ok, Some(bin.as_path())));
        assert!(lease_files(&dir).is_empty() && live_in_process(&dir) == 0, "status takes no lease");
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn disk_usage_splits_in_use_and_old() {
        let root = tmp_root("usage");
        let pinned = install(&root, &spec_v("2.0.0"));
        write(&pinned.join("blob"), &"x".repeat(1000));
        let old = install(&root, &spec_v("1.0.0"));
        write(&old.join("blob"), &"y".repeat(500));
        let u = engine_usage_in(&root, Engine::Codex, "2.0.0");
        assert_eq!(u.versions.len(), 2);
        assert_eq!(u.in_use_bytes, tree_size(&pinned));
        assert_eq!(u.old_bytes, tree_size(&old));
        assert!(u.in_use_bytes > u.old_bytes && u.old_bytes >= 500);
        let v = serde_json::to_value(&u).unwrap();
        assert_eq!(v["engine"], "codex");
        assert!(v["versions"][0]["lastUsed"].is_number());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn version_order_is_numeric() {
        assert!(cmp_versions("0.9.0", "0.10.0").is_lt());
        assert!(cmp_versions("2.1.346", "2.1.99").is_gt());
        assert!(cmp_versions("26.15.0", "26.15.0").is_eq());
    }
}
