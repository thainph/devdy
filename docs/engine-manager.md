# Engine Manager — shared contract

Devdy downloads and runs its own `claude`, `codex` and `node` binaries, pinned per app
build. It never uses a CLI or node installed on the machine. Apple Silicon macOS only.

This page is the contract the engine work units build on. Code: `src-tauri/src/engines/`
(`mod.rs` types + API, `manifest.rs` pins). Change a public signature only in coordination.

## Types (`crate::engines`)

```rust
pub enum Engine { Claude, Codex, Node }           // serde: "claude" | "codex" | "node"
Engine::ALL, as_str(), parse(&str), override_env_var()

pub fn resolve(engine: Engine) -> Result<EngineLease, EngineError>;
pub fn status(engine: Engine) -> EngineStatus;    // never fails; problems become `state`
pub fn check_platform() -> Result<(), EngineError>;
pub fn dev_override(engine: Engine) -> Option<PathBuf>;  // debug builds only

pub fn manifest() -> &'static Manifest;           // embedded src-tauri/engines.json
Manifest::get(engine) -> &EngineSpec
EngineSpec { version, source: Source, root, bin, extra_path, team_id }
EngineSpec::bin_rel(), extra_path_rel(), strip_root(archive_rel)
Source::Npm { spec, integrity } | Source::Url { url, sha256 }
Source::npm_name(), npm_version(), expected_digest()

pub fn engines_root() -> Result<PathBuf, EngineError>;   // ~/.devdy/engines
pub fn version_dir(engine, version) -> Result<PathBuf, EngineError>;
engines_root_in(home), engine_dir_in(root, e), version_dir_in(root, e, v)  // for tests
resolve_in(root, e), status_in(root, e)                                    // no platform/override
```

### `EngineStatus` (serde camelCase)

`{ engine, requiredVersion, installedVersion?, path?, state, progress?, error? }`

- `state`: `checking | ok | missing | outdated | installing | broken | error`.
- `error`: an `EngineError::code()` when `state` is `broken` or `error`.
- `path` is desktop-only; Remote must not forward it.
- `progress`: `InstallProgress { engine, version, phase, downloadedBytes, totalBytes? }`,
  `phase` ∈ `downloading | verifying | extracting | finalizing`. Also emitted on the Tauri
  event `engine://progress` (`PROGRESS_EVENT`).

### `EngineError`

Serializes as `{ code, engine | null, message }`. UI, Remote and Conductor key on `code`
only; Remote sends `code` + `engine`, never `message`. Messages never contain secrets.

| Code | Meaning | UI action |
|---|---|---|
| `engine_missing` | pinned version not installed | Install |
| `engine_broken` | version dir present, bin missing / not executable | Reinstall |
| `engine_installing` | install of pinned version running | wait / Cancel |
| `engine_outdated` | only an older version installed | auto download (U9) |
| `engine_unsupported_platform` | not macOS + aarch64 | "Apple Silicon only" |
| `engine_download_failed` | network / HTTP | Retry |
| `engine_integrity_mismatch` | hash ≠ manifest | Retry |
| `engine_codesign_failed` | `codesign --verify --strict` or Team ID failed | Retry / report |
| `engine_version_mismatch` | `--version` ≠ manifest | Retry / report |
| `engine_unsafe_archive` | archive entry violates the extraction contract | report |
| `engine_cancelled` | user cancelled install | — |
| `engine_in_use` | uninstall refused: a session still leases the version | stop sessions, retry |
| `engine_io` | filesystem error, `$HOME` unset | Retry |
| `engine_manifest_invalid` | embedded manifest bad (cannot ship: tests guard it) | — |

`EngineError::is_install_failure()` is true for the install/verify group (download…io).

## Lease semantics

`EngineLease { engine, version, root, bin, extra_path, guard }` — all paths absolute.

- `resolve` returns the **exact** manifest version or an error; never another version,
  never a system binary; it never downloads and is cheap (a few `stat`s).
- The lease keeps its version from GC until every clone is dropped (it is `Clone`; the
  guard is a shared `Arc<dyn LeaseGuard>`, released in its `Drop`). Hold it for the whole
  process tree: runs, parked warm sidecars (until real exit), login, translate, model /
  usage probes.
- `extra_path` (codex: the `rg` dir) goes on the codex process `PATH` right behind the
  sidecar-proxy shim dir, which Rust names exactly in `DEVDY_SHIM_BIN_DIR` (set with the
  `PATH` in `prepend_shim_path`); without that entry on `PATH` it goes last. A credential
  shim always wins. Node's dir
  is **never** added to a run's `PATH`; sidecars/MCP use `lease.bin` as an absolute path
  and shims get it via `DEVDY_NODE_BIN`.
- Dev override: `DEVDY_ENGINE_OVERRIDE_{CLAUDE,CODEX,NODE}` = absolute binary path, debug
  builds only. Gives `version = "dev-override"`, no guard, empty `extra_path`.
- Guard (`engines/lease.rs`): in-process refcount per version dir + file
  `<version>/.leases/<app-pid>-<id>.flock` that the guard keeps open under a shared
  `flock` (`LOCK_SH`) for its whole life, removed when the last clone drops. A lease is
  live while that lock is held: probes try `LOCK_EX|LOCK_NB` and only a failure counts, so
  a crashed app never leaves a live lease and pid reuse cannot fake one. Files without the
  `.flock` suffix (older builds) fall back to `kill(pid, 0)`.
- The lock fd is `O_CLOEXEC`, but spawners pass a copy to the process they start
  (`EngineLease::lock_fd` + `runs::sidecar::inherit_lease_fds`: a `dup` whose close-on-exec
  flag is cleared in the child only, numbers in `DEVDY_ENGINE_LEASE_FDS`). The lock lives on
  the shared open file description, so the version stays leased while any copy is open —
  across a `kill -9` of the app and a stopped sidecar. Node's `child_process.spawn` (libuv)
  closes every fd not in `stdio`, so the Codex sidecar hands them on to `codex app-server`
  explicitly (`stdio[3..]`) and drops the variable. Covered: every `SidecarLaunch::command`
  (runs, warm, translate, probes), `claude` login/status, `codex debug models`, `ssh-add`.
  The Claude sidecar (SDK-spawned `claude`) keeps them in node only. The guard's `Drop`
  removes the lease file only once no copy holds the lock; otherwise it stays (live) until
  the children exit and is then a dead file the probes ignore.
- A finished turn whose sidecar exited while its group lives on (a crash) has the group
  members running from a leased version dir killed and waited for before the drain drops
  its leases (`drop_turn_handles`); other members (background tool processes) stay. `resolve` touches `last-used` (unix secs) and
  never hands out an unguarded lease (a version vanishing mid-resolve is retried, then
  reported).
- `engine_installing` = the engine `.lock` is held (shared `flock` probe) **and** the
  pinned version is not usable; a usable pinned version always resolves.
- `engine_outdated` only for an installed version *older* than the pin; a newer one
  (another build's pin) leaves the state `missing`.
- Spawners hand leases to the drain with `runs::warm::set_spawn_leases(generation, …)`
  right before the spawn; the drain holds them until it returns, i.e. after the process
  exited, across warm turns (a parked entry keeps a clone in `ParkInfo::leases`).

### GC / disk usage (`engines::{gc, gc_all, disk_usage}`)

- `gc(engine)` (age rule), `gc_all(force_age)` (`true` = "Clean up old versions"); both
  return bytes freed. A version goes only if it is not this build's pin, has no live lease
  (in-process or file) and `last-used` is older than `GC_MIN_AGE_DAYS` — forced: older than
  `FORCE_MIN_AGE_SECS` (24 h). The other build's (dev ↔ release) pin is unknown here, so a
  forced GC still keeps anything used in the last day instead of deleting it.
- Holds the engine `.lock` (non-blocking: skipped while an install holds it); renames the
  version to `.tmp-gc-*` before a last lease check so a racing `resolve` either shows up
  (renamed back) or finds it gone (`engine_missing`). A failed rename back is logged and
  the loop goes on; the startup orphan cleanup puts a still-leased `.tmp-gc-<version>-*`
  back as `<version>` and deletes only unleased leftovers.
- Uninstall (codex only, `engines_uninstall`): releases idle warm sidecars on the version
  (`runs::warm::release_using`), waits up to 5 s for their leases, then
  `lease::remove_version_in` does the same lock + rename + recheck dance (refuses with
  `engine_in_use` while leased, `engine_installing` while the lock is held) and emits
  `engine://status`.
- `disk_usage()` → per engine `{ engine, inUseBytes, oldBytes, versions: [{ version, bytes,
  pinned, leased, lastUsed }] }`; "in use" = pinned or leased.

## Store layout

```
~/.devdy/engines/                 (0700)
  <engine>/
    .lock                         flock for installs (LOCK_FILE)
    .tmp-<rand>/                  in-progress download/extract (TMP_PREFIX), orphans removed at start
    <version>/                    exists only after a verified install was renamed into place
      .leases/<pid>-<id>          inter-process leases (LEASES_DIR)
      last-used                   GC age reference (LAST_USED_FILE)
      …                           the manifest `root` subtree of the archive
```

No global `current` pointer: each build resolves its own pinned version, so dev
(`vn.papay.devdy.dev`) and release share the store safely. GC deletes a version only if it
is not this build's pin, has no live lease, and `last-used` is older than 14 days
(`GC_MIN_AGE_DAYS`).

## Manifest (`src-tauri/engines.json`)

```json
{
  "platform": "darwin-arm64",
  "claude": { "version", "npm", "integrity", "root", "bin", "teamId" },
  "codex":  { "version", "npm", "integrity", "root", "bin", "extraPath", "teamId" },
  "node":   { "version", "url", "sha256", "root", "bin", "teamId" }
}
```

- Source: exactly one of `npm` + `integrity` (SRI `sha512-…` of the `.tgz`) or `url`
  (https) + `sha256` (lowercase hex).
- `root`, `bin`, `extraPath` are **archive-relative** (as in `tar tzf`). The installer
  extracts only the `root` subtree into `<version>/`, so a path lives at
  `<version>/<path minus root>` — use `bin_rel()` / `extra_path_rel()`.
- `version` is what `--version` reports (node without the leading `v`) and names the
  version dir. For claude the npm version is the SDK version (0.3.346 → CLI 2.1.346).
- `teamId` is the Apple Developer Team ID (`codesign -dv` → `TeamIdentifier`); required for
  claude and codex, optional (`null`) for node.

Current pins (verified 2026-12-14 against the real archives):

| Engine | Version | Binary in archive | Team ID |
|---|---|---|---|
| claude | 2.1.346 (SDK 0.3.346) | `package/claude` | `Q6L2SF6YDW` (Anthropic PBC) |
| codex | 0.177.4 | `package/vendor/aarch64-apple-darwin/bin/codex`, `rg` in `…/codex-path` | `2DC432GLL2` (OpenAI OpCo) |
| node | 26.15.0 | `node-v26.15.0-darwin-arm64/bin/node` | `HX7739G8FX` (Node.js Foundation) |

### `scripts/engines-manifest.mjs`

- `update [--claude <sdkVersion> | --claude-from-sdk] [--codex <v>] [--node <v|major>]`:
  pulls integrity from the npm registry and verifies its ECDSA registry signature, checks
  the provenance attestation subject against the integrity when one is published, reads
  node's `SHASUMS256.txt` (GPG-verified when `gpg` is installed, otherwise warns), and
  rewrites the manifest in canonical key order. It keeps `root`/`bin`/`extraPath`/`teamId`
  for npm engines — re-check them against the new tarball when a layout changes.
- `verify` (offline, build + CI): format rules (mirrors `manifest.rs`) plus
  `claude.version == claudeCodeVersion` and `claude.npm` version == installed SDK version
  of `sidecar/node_modules/@anthropic-ai/claude-agent-sdk` (skipped with a notice when
  not installed). Exit 1 on error, 2 on usage.
- Tests: `node --test scripts/engines-manifest.test.mjs`, `cargo test engines`.

## Install API (U2 — `engines/install.rs`)

```rust
pub async fn install(engine, cancel: CancellationToken, progress: impl Fn(InstallProgress))
    -> Result<PathBuf, EngineError>
pub fn is_installing(engine) -> bool          // delegates to lease::lock_held
pub fn cleanup_orphan_tmp()                   // call once at startup
pub(crate) async fn install_in(root, engine, spec, opts, cancel, progress) -> Result<PathBuf, EngineError>
```

- Acquires exclusive `flock` on `<engine>/.lock`; waits cancellably (polls every 150 ms).
- Returns immediately if the target version is already installed and usable.
- A present but broken target is moved aside and deleted only when unleased; a leased one
  fails with `engine_broken` ("still in use").
- `engines::jobs::{install, cancel}`: one install task per engine shared by the UI and the
  updater. A second request joins the running task (same result and cancel token); Cancel
  reaches it whoever started it. Its start emits `engine://status` with state `installing`
  (so a UI that did not start it shows progress and Cancel), and every end (ok / error /
  cancelled) emits it again. A panicking task still leaves the job table (drop guard).
- Writes `last-used` and sets `0700` on the extracted dir before the atomic rename.

## Lease / GC API (U3 — `engines/lease.rs`)

```rust
pub fn lock_held(root, engine) -> bool        // shared flock probe; true = install running
pub fn try_lock_engine(root, engine) -> io::Result<Option<EngineLock>>
pub fn touch_last_used(version_dir)
pub fn is_leased(version_dir) -> bool
pub fn gc(engine) -> Result<u64, EngineError>
pub fn gc_all(force_age: bool) -> Result<u64, EngineError>
pub fn disk_usage() -> Result<Vec<EngineUsage>, EngineError>
```

- `lock_held` is the canonical "install in progress" probe used by both `inspect` (U3)
  and `is_installing_in` (U2). Both delegates avoid a duplicate LOCK_EX probe.

## Background updater (U9 — `engines/update.rs`)

```rust
pub fn startup(app: tauri::AppHandle)   // spawn once from lib.rs; second calls are no-ops
pub fn ensure_ready(engine) -> Result<(), EngineError>  // non-blocking readiness check
```

Auto-install policy when `outdated`:
- `claude` / `node`: always.
- `codex`: only when `installed_version` is `Some` (never-installed → EngineSetup).
- `missing`: never auto-installs (EngineSetup handles first-time install).

Retries up to 3 times with exponential backoff (2 s / 4 s) on retryable errors
(`engine_download_failed`, `engine_io`, `engine_integrity_mismatch`), each attempt through
the shared `engines::jobs::install` (so the UI's Cancel stops it). Emits
`engine://progress` during install and `engine://status` on each state change.

## File ownership (spec §14)

| Unit | Owns |
|---|---|
| U1 | `engines/mod.rs` types + API signatures, `engines/manifest.rs`, `engines.json`, `scripts/engines-manifest.mjs`, this doc |
| U2 | `engines/install.rs`, `src-tauri/Cargo.toml` (only U2 edits it) |
| U3 | `engines/lease.rs`, bodies of `resolve`/`status` in `engines/mod.rs`, GC, `runs/warm.rs` |
| U4 | call sites (`runs.rs` — only U4 edits it, `sidecar.rs`, `mcp.rs`, `models.rs`, `stats.rs`, `translate.rs`, `claude_accounts.rs`, `conductor/tools.rs`, `sidecar*/main.mjs`) |
| U5 | `sidecar-proxy/` shims → `/bin/sh` wrappers using `DEVDY_NODE_BIN` |
| U6 | migration dropping `*_path` settings, `settings.rs`, `appSettings.ts`, field removal in `SettingsView.vue`, `WebEngineSection.vue` |
| U7 | `commands/engines.rs`, `lib.rs` handler registration, EngineSetup / Settings → Engines UI, i18n |
| U8 | `ensure-sidecar-deps.mjs`, `check-sidecar-resources.test.mjs`, `release.yml`, `ci.yml`, `test-mocked.mjs` |
| U9 | `engines/update.rs`, `lib.rs` (add lines) |
| U10 | `remote/{command,handler,protocol}.rs` (`engines.status`), Conductor error codes |
| U11 | `.github/workflows/engines-upstream.yml`, `scripts/engines-upstream.mjs` |
