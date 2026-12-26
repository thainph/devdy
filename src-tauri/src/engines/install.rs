//! Engine installer (spec §7, §12): download the pinned archive, check its
//! hash, extract the manifest `root` under a strict contract, check the code
//! signature + Team ID and `--version`, then atomically rename the result to
//! `<engines_root>/<engine>/<version>/`.
//!
//! Everything happens under an exclusive `flock` on `<engine>/.lock`, inside a
//! private `<engine>/.tmp-<rand>/` that is removed on any failure, on
//! cancellation and (if the process died) by [`cleanup_orphan_tmp`] at
//! startup. A version dir therefore only ever appears fully verified.
//!
//! An already installed, usable version is returned as is and never
//! overwritten: another process may be running it.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256, Sha512};
use tokio_util::sync::CancellationToken;

use super::manifest::{self, EngineSpec, Source};
use super::{
    engine_dir_in, engines_root, is_executable, version_dir_in, Engine, EngineError, InstallPhase,
    InstallProgress, LAST_USED_FILE, LOCK_FILE, TMP_PREFIX,
};

const NPM_REGISTRY: &str = "https://registry.npmjs.org";
/// Hard cap on the downloaded archive.
const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024;
/// Hard cap on the sum of entry sizes in an archive.
const MAX_TOTAL_BYTES: u64 = 1536 * 1024 * 1024;
/// Hard cap on the number of entries in an archive.
const MAX_ENTRIES: usize = 50_000;
/// `--version` probe budget.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Symlink hops followed while checking where a link really points.
const MAX_SYMLINK_HOPS: usize = 40;
const LOCK_POLL: Duration = Duration::from_millis(150);
const PROGRESS_STEP_BYTES: u64 = 1024 * 1024;

/// Archive guard rails. Production uses [`Limits::default`]; tests shrink them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub max_download_bytes: u64,
    pub max_total_bytes: u64,
    pub max_entries: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_download_bytes: MAX_DOWNLOAD_BYTES,
            max_total_bytes: MAX_TOTAL_BYTES,
            max_entries: MAX_ENTRIES,
        }
    }
}

/// Knobs of one install. Production: [`InstallOptions::for_spec`].
#[derive(Debug, Clone)]
pub(crate) struct InstallOptions {
    pub url: String,
    pub limits: Limits,
    /// `codesign --verify --strict` + Team ID (off only in tests: fixtures
    /// are unsigned scripts).
    pub verify_codesign: bool,
    /// Honour `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` (off in tests, which
    /// talk to a local server).
    pub use_env_proxy: bool,
}

impl InstallOptions {
    pub fn for_spec(spec: &EngineSpec) -> Self {
        InstallOptions {
            url: download_url(spec),
            limits: Limits::default(),
            verify_codesign: true,
            use_env_proxy: true,
        }
    }
}

/// Where the pinned archive is downloaded from: the npm registry tarball for
/// npm sources, the manifest URL otherwise. Always https.
pub fn download_url(spec: &EngineSpec) -> String {
    match &spec.source {
        Source::Url { url, .. } => url.clone(),
        Source::Npm { .. } => {
            let name = spec.source.npm_name().unwrap_or_default();
            let version = spec.source.npm_version().unwrap_or_default();
            let base = name.rsplit('/').next().unwrap_or(name);
            format!("{NPM_REGISTRY}/{name}/-/{base}-{version}.tgz")
        }
    }
}

// ----------------------------------------------------------------- public --

/// Install the version of `engine` pinned by this build's manifest into
/// `~/.devdy/engines` and return its version dir.
///
/// Returns immediately if that version is already installed and usable.
/// Waits (cancellably) while another process/task installs the same engine.
/// `progress` is called from the installing task; the caller forwards it to
/// [`super::PROGRESS_EVENT`].
pub async fn install(
    engine: Engine,
    cancel: CancellationToken,
    progress: impl Fn(InstallProgress) + Send + Sync,
) -> Result<PathBuf, EngineError> {
    super::check_platform()?;
    let root = engines_root()?;
    let spec = manifest::spec(engine);
    install_in(
        &root,
        engine,
        spec,
        &InstallOptions::for_spec(spec),
        &cancel,
        &progress,
    )
    .await
}

/// `true` while some process holds the install lock of `engine`.
#[allow(dead_code)] // contract API (.workspace/docs/03-design/engine-manager.md), not called yet
pub fn is_installing(engine: Engine) -> bool {
    engines_root()
        .map(|r| is_installing_in(&r, engine))
        .unwrap_or(false)
}

/// [`is_installing`] against an explicit store root.
#[allow(dead_code)] // contract API (.workspace/docs/03-design/engine-manager.md), not called yet
pub fn is_installing_in(root: &Path, engine: Engine) -> bool {
    super::lease::lock_held(root, engine)
}

/// Remove orphaned `.tmp-*` dirs left by a crashed or killed install. Engines
/// whose install lock is currently held are skipped (that install owns its
/// tmp dir). Call once at startup.
pub fn cleanup_orphan_tmp() {
    if let Ok(root) = engines_root() {
        cleanup_orphan_tmp_in(&root);
    }
}

/// [`cleanup_orphan_tmp`] against an explicit store root; returns how many
/// dirs were removed. A `.tmp-gc-<version>-*` dir a GC left behind while it
/// was still leased (its rename back failed) is put back as `<version>`.
pub fn cleanup_orphan_tmp_in(root: &Path) -> usize {
    let mut removed = 0;
    for engine in Engine::ALL {
        let dir = engine_dir_in(root, engine);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let Ok(maybe_lock) = super::lease::try_lock_engine(root, engine) else {
            continue;
        };
        let Some(_lock) = maybe_lock else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(TMP_PREFIX) {
                let p = e.path();
                if let Some(version) = super::lease::gc_tmp_version(&name) {
                    if super::lease::is_leased(&p) {
                        let back = version_dir_in(root, engine, version);
                        if back.exists() || back.is_symlink() {
                            tracing::warn!(%engine, version, "leased gc leftover kept: version dir exists");
                        } else if let Err(err) = fs::rename(&p, &back) {
                            tracing::warn!(%engine, version, "leased gc leftover not restored: {err}");
                        }
                        continue;
                    }
                }
                let res = if p.is_dir() && !p.is_symlink() {
                    fs::remove_dir_all(&p)
                } else {
                    fs::remove_file(&p)
                };
                match res {
                    Ok(()) => removed += 1,
                    Err(err) => {
                        tracing::warn!(engine = %engine, "engine tmp cleanup failed: {err}")
                    }
                }
            }
        }
    }
    removed
}

// ---------------------------------------------------------------- install --

/// [`install`] with an explicit root, spec and options (tests, U9).
pub(crate) async fn install_in(
    root: &Path,
    engine: Engine,
    spec: &EngineSpec,
    opts: &InstallOptions,
    cancel: &CancellationToken,
    progress: &(dyn Fn(InstallProgress) + Send + Sync),
) -> Result<PathBuf, EngineError> {
    let io_err = |what: &str, e: io::Error| EngineError::Io {
        engine,
        reason: format!("{what}: {e}"),
    };
    let target = version_dir_in(root, engine, &spec.version);
    if is_usable(&target, spec) {
        return Ok(target);
    }

    let engine_dir = engine_dir_in(root, engine);
    make_private_dir(root).map_err(|e| io_err("create engines dir", e))?;
    make_private_dir(&engine_dir).map_err(|e| io_err("create engine dir", e))?;
    let _lock = acquire_lock(engine, &engine_dir, cancel).await?;

    // Someone else may have finished while we waited for the lock.
    if is_usable(&target, spec) {
        return Ok(target);
    }

    let tmp = TmpDir::create(&engine_dir).map_err(|e| io_err("create tmp dir", e))?;
    if target.exists() || target.is_symlink() {
        // Present but unusable (bin missing / not executable). Something may
        // still run from it (a process started before the bin went bad), so
        // only an unleased one is moved aside for `tmp` to delete.
        if super::lease::is_leased(&target) {
            return Err(EngineError::Broken {
                engine,
                version: spec.version.clone(),
                reason: "broken version is still in use; stop the sessions using it and retry"
                    .into(),
            });
        }
        fs::rename(&target, tmp.path.join("stale"))
            .map_err(|e| io_err("move broken version", e))?;
    }

    let emit = |phase, downloaded_bytes, total_bytes| {
        progress(InstallProgress {
            engine,
            version: spec.version.clone(),
            phase,
            downloaded_bytes,
            total_bytes,
        })
    };

    // Download + hash in one pass.
    let archive = tmp.path.join("archive");
    let (digest, size) = download(engine, spec, opts, &archive, cancel, &emit).await?;

    emit(InstallPhase::Verifying, size, Some(size));
    if digest != spec.source.expected_digest() {
        return Err(EngineError::IntegrityMismatch { engine });
    }

    emit(InstallPhase::Extracting, size, Some(size));
    let extracted = tmp.path.join("extracted");
    {
        let (archive, extracted, root_prefix, limits, cancel) = (
            archive.clone(),
            extracted.clone(),
            spec.root.clone(),
            opts.limits,
            cancel.clone(),
        );
        tokio::task::spawn_blocking(move || {
            extract(&archive, &extracted, &root_prefix, &limits, &cancel)
        })
        .await
        .map_err(|e| EngineError::Io {
            engine,
            reason: format!("extract task: {e}"),
        })?
        .map_err(|r| r.into_error(engine))?;
    }
    let _ = fs::remove_file(&archive);

    emit(InstallPhase::Finalizing, size, Some(size));
    let bin = extracted.join(spec.bin_rel());
    if !is_executable(&bin) || bin.is_symlink() {
        return Err(EngineError::Broken {
            engine,
            version: spec.version.clone(),
            reason: "binary missing from archive or not executable".into(),
        });
    }
    for p in spec.extra_path_rel() {
        if !extracted.join(&p).is_dir() {
            return Err(EngineError::Broken {
                engine,
                version: spec.version.clone(),
                reason: format!("extraPath {} missing from archive", p.display()),
            });
        }
    }
    if opts.verify_codesign {
        verify_codesign(engine, &bin, spec.team_id.as_deref(), cancel).await?;
    }
    probe_version(engine, &bin, &spec.version, &tmp.path, cancel).await?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    fs::write(extracted.join(LAST_USED_FILE), format!("{now}\n"))
        .map_err(|e| io_err("write last-used", e))?;
    fs::set_permissions(&extracted, fs::Permissions::from_mode(0o700))
        .map_err(|e| io_err("chmod version dir", e))?;
    if cancel.is_cancelled() {
        return Err(EngineError::Cancelled { engine });
    }
    fs::rename(&extracted, &target).map_err(|e| io_err("activate version", e))?;
    Ok(target)
}

fn is_usable(version_dir: &Path, spec: &EngineSpec) -> bool {
    version_dir.is_dir()
        && !version_dir.is_symlink()
        && is_executable(&version_dir.join(spec.bin_rel()))
}

/// `create_dir_all` + chmod 0700 (the store must not be world readable).
fn make_private_dir(p: &Path) -> io::Result<()> {
    fs::create_dir_all(p)?;
    if fs::symlink_metadata(p)?.file_type().is_symlink() {
        return Err(io::Error::other("refusing a symlinked store dir"));
    }
    fs::set_permissions(p, fs::Permissions::from_mode(0o700))
}

/// `<engine>/.tmp-<rand>`, removed on drop (failure, cancellation, success
/// after the rename moved `extracted` out).
struct TmpDir {
    path: PathBuf,
}

impl TmpDir {
    fn create(engine_dir: &Path) -> io::Result<Self> {
        let path = engine_dir.join(format!("{TMP_PREFIX}{}", uuid::Uuid::new_v4().simple()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(TmpDir { path })
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.path) {
            if e.kind() != io::ErrorKind::NotFound {
                tracing::warn!("engine tmp dir not removed: {e}");
            }
        }
    }
}

// ------------------------------------------------------------------- lock --

fn open_lock(engine_dir: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(engine_dir.join(LOCK_FILE))
}

/// Non-blocking exclusive `flock`; `Ok(false)` when someone else holds it.
fn try_flock(f: &File) -> io::Result<bool> {
    // SAFETY: plain syscall on a valid, owned fd.
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if r == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(false)
    } else {
        Err(e)
    }
}

/// Exclusive install lock, held until the returned file is dropped.
async fn acquire_lock(
    engine: Engine,
    engine_dir: &Path,
    cancel: &CancellationToken,
) -> Result<File, EngineError> {
    let f = open_lock(engine_dir).map_err(|e| EngineError::Io {
        engine,
        reason: format!("open install lock: {e}"),
    })?;
    loop {
        match try_flock(&f) {
            Ok(true) => return Ok(f),
            Ok(false) => {}
            Err(e) => {
                return Err(EngineError::Io {
                    engine,
                    reason: format!("install lock: {e}"),
                })
            }
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Cancelled { engine }),
            _ = tokio::time::sleep(LOCK_POLL) => {}
        }
    }
}

// --------------------------------------------------------------- download --

enum Hasher {
    Sha512(Sha512),
    Sha256(Sha256),
}

impl Hasher {
    fn for_source(s: &Source) -> Self {
        match s {
            Source::Npm { .. } => Hasher::Sha512(Sha512::new()),
            Source::Url { .. } => Hasher::Sha256(Sha256::new()),
        }
    }
    fn update(&mut self, b: &[u8]) {
        match self {
            Hasher::Sha512(h) => h.update(b),
            Hasher::Sha256(h) => h.update(b),
        }
    }
    fn finish(self) -> Vec<u8> {
        match self {
            Hasher::Sha512(h) => h.finalize().to_vec(),
            Hasher::Sha256(h) => h.finalize().to_vec(),
        }
    }
}

/// Stream `opts.url` into `dest`, hashing as it goes. Returns (digest, size).
async fn download(
    engine: Engine,
    spec: &EngineSpec,
    opts: &InstallOptions,
    dest: &Path,
    cancel: &CancellationToken,
    emit: &(dyn Fn(InstallPhase, u64, Option<u64>) + Send + Sync),
) -> Result<(Vec<u8>, u64), EngineError> {
    let fail = |reason: String| EngineError::Download { engine, reason };
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("Devdy/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        // Never follow a redirect off https.
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() >= 10 || a.url().scheme() != "https" {
                a.stop()
            } else {
                a.follow()
            }
        }));
    if !opts.use_env_proxy {
        builder = builder.no_proxy();
    }
    let client = builder
        .build()
        .map_err(|e| fail(format!("http client: {e}")))?;

    let send = client.get(&opts.url).send();
    let mut resp = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled { engine }),
        r = send => r.map_err(|e| fail(short_reqwest_error(&e)))?,
    };
    if !resp.status().is_success() {
        return Err(fail(format!("HTTP {}", resp.status().as_u16())));
    }
    let total = resp.content_length();
    if total.is_some_and(|t| t > opts.limits.max_download_bytes) {
        return Err(fail("archive larger than the download limit".into()));
    }

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)
        .map_err(|e| EngineError::Io {
            engine,
            reason: format!("create archive file: {e}"),
        })?;
    let mut hasher = Hasher::for_source(&spec.source);
    let mut got: u64 = 0;
    let mut last_emit = 0u64;
    emit(InstallPhase::Downloading, 0, total);
    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Cancelled { engine }),
            c = resp.chunk() => c.map_err(|e| fail(short_reqwest_error(&e)))?,
        };
        let Some(chunk) = chunk else { break };
        got += chunk.len() as u64;
        if got > opts.limits.max_download_bytes {
            return Err(fail("archive larger than the download limit".into()));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|e| EngineError::Io {
            engine,
            reason: format!("write archive: {e}"),
        })?;
        if got - last_emit >= PROGRESS_STEP_BYTES {
            last_emit = got;
            emit(InstallPhase::Downloading, got, total);
        }
    }
    if total.is_some_and(|t| t != got) {
        return Err(fail("download ended early".into()));
    }
    file.sync_all().map_err(|e| EngineError::Io {
        engine,
        reason: format!("flush archive: {e}"),
    })?;
    emit(InstallPhase::Downloading, got, total.or(Some(got)));
    Ok((hasher.finish(), got))
}

/// reqwest errors without the URL (keeps messages short and free of any
/// proxy credentials an env URL might carry).
fn short_reqwest_error(e: &reqwest::Error) -> String {
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "could not connect"
    } else if e.is_body() || e.is_decode() {
        "connection dropped while downloading"
    } else if e.is_redirect() {
        "bad redirect"
    } else {
        "request failed"
    };
    kind.to_string()
}

// ---------------------------------------------------------------- extract --

/// Why extraction stopped.
#[derive(Debug)]
pub(crate) enum Reject {
    Unsafe(String),
    Io(String),
    Cancelled,
}

impl Reject {
    fn into_error(self, engine: Engine) -> EngineError {
        match self {
            Reject::Unsafe(reason) => EngineError::UnsafeArchive { engine, reason },
            Reject::Io(reason) => EngineError::Io { engine, reason },
            Reject::Cancelled => EngineError::Cancelled { engine },
        }
    }
}

impl From<io::Error> for Reject {
    fn from(e: io::Error) -> Self {
        Reject::Io(format!("extract: {e}"))
    }
}

fn unsafe_(msg: impl Into<String>) -> Reject {
    Reject::Unsafe(msg.into())
}

/// Extract the `root_prefix` subtree of the gzip'd tar `archive` into `dest`
/// (created; must not exist), with `root_prefix` stripped.
///
/// The whole archive is rejected — not just the entry — if any entry (inside
/// `root` or not) has an absolute path or a `..` component, is a device /
/// fifo / socket / sparse file, is a symlink whose target is absolute or
/// resolves (through any chain of symlinks) outside `dest`, is a hardlink to
/// anything but a regular file already extracted under `root`, would write
/// through a symlink or over an existing entry, or when the entry count or
/// total size exceeds `limits`. Exec bits are kept; setuid/setgid/sticky and
/// group/other write bits are dropped.
pub(crate) fn extract(
    archive: &Path,
    dest: &Path,
    root_prefix: &str,
    limits: &Limits,
    cancel: &CancellationToken,
) -> Result<(), Reject> {
    use tar::EntryType;

    let root_parts: Vec<&str> = root_prefix.split('/').filter(|c| !c.is_empty()).collect();
    fs::DirBuilder::new().mode(0o700).create(dest)?;

    let gz = flate2::read::GzDecoder::new(io::BufReader::new(File::open(archive)?));
    let mut ar = tar::Archive::new(gz);
    let mut count = 0usize;
    let mut total = 0u64;
    let mut symlinks: Vec<Vec<String>> = Vec::new();

    for entry in ar
        .entries()
        .map_err(|e| unsafe_(format!("not a tar.gz: {e}")))?
    {
        if cancel.is_cancelled() {
            return Err(Reject::Cancelled);
        }
        let mut entry = entry.map_err(|e| unsafe_(format!("corrupt archive: {e}")))?;
        count += 1;
        if count > limits.max_entries {
            return Err(unsafe_(format!("more than {} entries", limits.max_entries)));
        }
        let kind = entry.header().entry_type();
        if kind == EntryType::XGlobalHeader {
            continue;
        }
        let size = entry
            .header()
            .size()
            .map_err(|e| unsafe_(format!("bad size: {e}")))?;
        total = total.saturating_add(size);
        if total > limits.max_total_bytes {
            return Err(unsafe_(format!(
                "content larger than {} bytes",
                limits.max_total_bytes
            )));
        }

        let parts = entry_parts(&entry.path_bytes())?;
        let rel = strip_parts(&parts, &root_parts);
        match kind {
            EntryType::Regular | EntryType::Continuous | EntryType::Directory => {}
            EntryType::Symlink | EntryType::Link => {}
            other => {
                return Err(unsafe_(format!(
                    "special entry {} ({other:?})",
                    parts.join("/")
                )))
            }
        }
        // Link entries are validated even outside `root`.
        let link = match kind {
            EntryType::Symlink | EntryType::Link => {
                let raw = entry
                    .link_name_bytes()
                    .ok_or_else(|| unsafe_(format!("link {} has no target", parts.join("/"))))?;
                Some(
                    std::str::from_utf8(&raw)
                        .map_err(|_| unsafe_("non-UTF-8 link target"))?
                        .to_string(),
                )
            }
            _ => None,
        };
        if kind == EntryType::Symlink {
            let t = link.as_deref().unwrap_or_default();
            if t.is_empty() || t.starts_with('/') {
                return Err(unsafe_(format!(
                    "symlink {} -> {t} is absolute",
                    parts.join("/")
                )));
            }
            if t.contains('\0') {
                return Err(unsafe_("NUL in link target"));
            }
            // Lexical check relative to the archive root (also for skipped
            // entries); the real check against `dest` follows.
            let parent = &parts[..parts.len().saturating_sub(1)];
            if lexical_escapes(parent, t) {
                return Err(unsafe_(format!(
                    "symlink {} -> {t} leaves the archive",
                    parts.join("/")
                )));
            }
        }
        if kind == EntryType::Link {
            entry_parts(link.as_deref().unwrap_or_default().as_bytes())?;
        }

        let Some(rel) = rel else { continue }; // outside root: checked, skipped
        if rel.is_empty() {
            continue; // the root dir itself
        }
        let out = ensure_parents(dest, &rel)?;

        match kind {
            EntryType::Directory => match fs::symlink_metadata(&out) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(unsafe_(format!("{} is not a directory", rel.join("/")))),
                Err(_) => fs::DirBuilder::new().mode(0o755).create(&out)?,
            },
            EntryType::Regular | EntryType::Continuous => {
                no_existing(&out, &rel)?;
                let mode = entry.header().mode().unwrap_or(0o644);
                let mut f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&out)?;
                let copied = io::copy(&mut (&mut entry).take(size), &mut f)?;
                if copied != size {
                    return Err(unsafe_(format!("{} is truncated", rel.join("/"))));
                }
                f.set_permissions(fs::Permissions::from_mode((mode & 0o755) | 0o600))?;
            }
            EntryType::Symlink => {
                no_existing(&out, &rel)?;
                let t = link.unwrap_or_default();
                let parent = rel[..rel.len() - 1].to_vec();
                resolve_inside(dest, parent, &t)
                    .map_err(|m| unsafe_(format!("symlink {} -> {t}: {m}", rel.join("/"))))?;
                std::os::unix::fs::symlink(&t, &out)?;
                symlinks.push(rel);
            }
            EntryType::Link => {
                no_existing(&out, &rel)?;
                let t = link.unwrap_or_default();
                let tparts = entry_parts(t.as_bytes())?;
                let trel = strip_parts(&tparts, &root_parts)
                    .filter(|r| !r.is_empty())
                    .ok_or_else(|| {
                        unsafe_(format!("hardlink {} -> {t} leaves root", rel.join("/")))
                    })?;
                let src = ensure_parents_existing(dest, &trel)?;
                match fs::symlink_metadata(&src) {
                    Ok(m) if m.file_type().is_file() => {}
                    _ => {
                        return Err(unsafe_(format!(
                            "hardlink {} -> {t} is not an extracted regular file",
                            rel.join("/")
                        )))
                    }
                }
                fs::hard_link(&src, &out)?;
            }
            _ => unreachable!(),
        }
    }

    // Later entries can change where an earlier symlink resolves: re-check
    // every link against the final tree.
    for rel in &symlinks {
        let p = dest.join(rel.join("/"));
        let t = fs::read_link(&p)?;
        let t = t.to_str().ok_or_else(|| unsafe_("non-UTF-8 link target"))?;
        resolve_inside(dest, rel[..rel.len() - 1].to_vec(), t)
            .map_err(|m| unsafe_(format!("symlink {} -> {t}: {m}", rel.join("/"))))?;
    }
    Ok(())
}

/// Split an archive path into components, rejecting absolute paths, `..`
/// and NUL; `.` and empty components are dropped.
fn entry_parts(raw: &[u8]) -> Result<Vec<String>, Reject> {
    let s = std::str::from_utf8(raw).map_err(|_| unsafe_("non-UTF-8 entry path"))?;
    if s.starts_with('/') {
        return Err(unsafe_(format!("absolute path {s}")));
    }
    let mut out = Vec::new();
    for c in s.split('/') {
        match c {
            "" | "." => {}
            ".." => return Err(unsafe_(format!("path traversal in {s}"))),
            c if c.contains('\0') => return Err(unsafe_("NUL in entry path")),
            c => out.push(c.to_string()),
        }
    }
    Ok(out)
}

/// `parts` with the `root` prefix removed, or `None` when outside `root`.
fn strip_parts(parts: &[String], root: &[&str]) -> Option<Vec<String>> {
    if parts.len() < root.len() || parts.iter().zip(root).any(|(a, b)| a != b) {
        return None;
    }
    Some(parts[root.len()..].to_vec())
}

/// Does `target`, read from `parent`, climb above the archive top level?
fn lexical_escapes(parent: &[String], target: &str) -> bool {
    let mut depth = parent.len();
    for c in target.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    false
}

/// Create the parent dirs of `rel` under `dest`, refusing to go through a
/// symlink or a non-directory. Returns the full output path.
fn ensure_parents(dest: &Path, rel: &[String]) -> Result<PathBuf, Reject> {
    let mut p = dest.to_path_buf();
    for c in &rel[..rel.len() - 1] {
        p.push(c);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_dir() => {}
            Ok(_) => {
                return Err(unsafe_(format!(
                    "entry {} goes through a link or file",
                    rel.join("/")
                )))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::DirBuilder::new().mode(0o755).create(&p)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    p.push(&rel[rel.len() - 1]);
    Ok(p)
}

/// Like [`ensure_parents`] but nothing is created (hardlink sources).
fn ensure_parents_existing(dest: &Path, rel: &[String]) -> Result<PathBuf, Reject> {
    let mut p = dest.to_path_buf();
    for c in &rel[..rel.len() - 1] {
        p.push(c);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_dir() => {}
            _ => {
                return Err(unsafe_(format!(
                    "hardlink source {} unavailable",
                    rel.join("/")
                )))
            }
        }
    }
    p.push(&rel[rel.len() - 1]);
    Ok(p)
}

fn no_existing(p: &Path, rel: &[String]) -> Result<(), Reject> {
    match fs::symlink_metadata(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => Err(unsafe_(format!("duplicate entry {}", rel.join("/")))),
    }
}

/// Resolve `target` (relative, read from `start` under `dest`) following any
/// symlinks already on disk; `Err` if it ever leaves `dest`. Missing
/// components are resolved lexically (dangling links inside are allowed).
fn resolve_inside(dest: &Path, start: Vec<String>, target: &str) -> Result<(), String> {
    let mut cur = start;
    let mut todo: VecDeque<String> = target.split('/').map(str::to_string).collect();
    let mut hops = 0usize;
    while let Some(c) = todo.pop_front() {
        match c.as_str() {
            "" | "." => {}
            ".." => {
                if cur.pop().is_none() {
                    return Err("resolves outside the install dir".into());
                }
            }
            _ => {
                let mut p = dest.to_path_buf();
                for x in &cur {
                    p.push(x);
                }
                p.push(&c);
                match fs::symlink_metadata(&p) {
                    Ok(m) if m.file_type().is_symlink() => {
                        hops += 1;
                        if hops > MAX_SYMLINK_HOPS {
                            return Err("too many levels of symlinks".into());
                        }
                        let t = fs::read_link(&p).map_err(|e| e.to_string())?;
                        let t = t.to_str().ok_or("non-UTF-8 link target")?;
                        if t.starts_with('/') {
                            return Err("chains to an absolute symlink".into());
                        }
                        for (i, x) in t.split('/').enumerate() {
                            todo.insert(i, x.to_string());
                        }
                    }
                    _ => cur.push(c),
                }
            }
        }
    }
    Ok(())
}

// ----------------------------------------------------------------- checks --

/// Run a short-lived checker process with a clean env, killed on timeout or
/// cancellation. Returns (success, stdout + stderr).
async fn run_check(
    engine: Engine,
    mut cmd: tokio::process::Command,
    cancel: &CancellationToken,
) -> Result<(bool, String), EngineError> {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| EngineError::Io {
        engine,
        reason: format!("spawn check: {e}"),
    })?;
    let out = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled { engine }),
        r = tokio::time::timeout(VERSION_TIMEOUT, child.wait_with_output()) => match r {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Err(EngineError::Io { engine, reason: format!("check: {e}") }),
            Err(_) => return Ok((false, "timed out".into())),
        },
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

/// Minimal environment for anything executed during install: no tokens, no
/// `GIT_CONFIG_*`, no user config — `HOME` points into the tmp dir.
fn clean_command(program: &Path, scratch: &Path) -> tokio::process::Command {
    let home = scratch.join("home");
    let _ = fs::create_dir_all(&home);
    let mut cmd = tokio::process::Command::new(program);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", &home)
        .env("TMPDIR", scratch)
        .env("LANG", "C")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .env("CODEX_HOME", home.join(".codex"))
        .current_dir(scratch);
    cmd
}

async fn verify_codesign(
    engine: Engine,
    bin: &Path,
    team_id: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(), EngineError> {
    let codesign = Path::new("/usr/bin/codesign");
    let scratch = bin.parent().unwrap_or(Path::new("/"));
    let mut cmd = tokio::process::Command::new(codesign);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["--verify", "--strict"])
        .arg(bin)
        .current_dir(scratch);
    let (ok, text) = run_check(engine, cmd, cancel).await?;
    if !ok {
        return Err(EngineError::Codesign {
            engine,
            reason: format!("signature invalid ({})", first_line(&text)),
        });
    }
    let Some(expected) = team_id else {
        return Ok(());
    };
    let mut cmd = tokio::process::Command::new(codesign);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-dv", "--verbose=4"])
        .arg(bin)
        .current_dir(scratch);
    let (ok, text) = run_check(engine, cmd, cancel).await?;
    let actual = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("TeamIdentifier="))
        .map(str::trim);
    match actual {
        Some(t) if ok && t == expected => Ok(()),
        Some(t) => Err(EngineError::Codesign {
            engine,
            reason: format!("Team ID {t}, expected {expected}"),
        }),
        None => Err(EngineError::Codesign {
            engine,
            reason: "no Team ID in signature".into(),
        }),
    }
}

async fn probe_version(
    engine: Engine,
    bin: &Path,
    expected: &str,
    scratch: &Path,
    cancel: &CancellationToken,
) -> Result<(), EngineError> {
    let mut cmd = clean_command(bin, scratch);
    cmd.arg("--version");
    let (ok, text) = run_check(engine, cmd, cancel).await?;
    if ok && reports_version(&text, expected) {
        return Ok(());
    }
    let actual = first_line(&text);
    Err(EngineError::VersionMismatch {
        engine,
        expected: expected.to_string(),
        actual: if actual.is_empty() {
            "nothing".into()
        } else {
            actual
        },
    })
}

/// `true` when `version` appears in `out` as a whole token (`v` prefix ok):
/// `2.1.346 (Claude Code)`, `codex-cli 0.177.4`, `v26.15.0`.
fn reports_version(out: &str, version: &str) -> bool {
    out.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .any(|t| t == version || t.strip_prefix('v') == Some(version))
}

fn first_line(s: &str) -> String {
    let l = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    l.chars().take(160).collect()
}

#[cfg(test)]
mod tests;
