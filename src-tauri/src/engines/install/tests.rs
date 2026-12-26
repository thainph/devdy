use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// --------------------------------------------------------------- fixtures --

fn tmp_root(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "devdy-install-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

enum E<'a> {
    File(&'a str, &'a [u8], u32),
    Dir(&'a str),
    Sym(&'a str, &'a str),
    Hard(&'a str, &'a str),
    Fifo(&'a str),
    Char(&'a str),
}

/// Build a .tgz with raw names (bypassing tar::Builder's own path checks so
/// malicious entries can be produced).
fn tgz(entries: &[E]) -> Vec<u8> {
    let enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(enc);
    for e in entries {
        let mut h = tar::Header::new_gnu();
        let (name, kind, data, mode, link): (&str, tar::EntryType, &[u8], u32, Option<&str>) =
            match e {
                E::File(n, d, m) => (n, tar::EntryType::Regular, d, *m, None),
                E::Dir(n) => (n, tar::EntryType::Directory, b"", 0o755, None),
                E::Sym(n, t) => (n, tar::EntryType::Symlink, b"", 0o777, Some(t)),
                E::Hard(n, t) => (n, tar::EntryType::Link, b"", 0o644, Some(t)),
                E::Fifo(n) => (n, tar::EntryType::Fifo, b"", 0o644, None),
                E::Char(n) => (n, tar::EntryType::Char, b"", 0o644, None),
            };
        let old = h.as_old_mut();
        old.name[..name.len()].copy_from_slice(name.as_bytes());
        if let Some(t) = link {
            old.linkname[..t.len()].copy_from_slice(t.as_bytes());
        }
        h.set_entry_type(kind);
        h.set_mode(mode);
        h.set_size(data.len() as u64);
        h.set_mtime(0);
        h.set_cksum();
        b.append(&h, data).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

const SCRIPT_OK: &[u8] = b"#!/bin/sh\necho \"1.2.3 (Fake CLI)\"\n";

/// A node-like archive: root dir, bin, internal symlink, extra path dir.
fn good_archive() -> Vec<u8> {
    tgz(&[
        E::Dir("pkg-1.2.3/"),
        E::Dir("pkg-1.2.3/bin/"),
        E::File("pkg-1.2.3/bin/tool", SCRIPT_OK, 0o755),
        E::Sym("pkg-1.2.3/bin/npm", "../lib/npm/cli.js"),
        E::Dir("pkg-1.2.3/lib/npm/"),
        E::File("pkg-1.2.3/lib/npm/cli.js", b"console.log(1)\n", 0o644),
        E::Hard("pkg-1.2.3/lib/npm/cli-copy.js", "pkg-1.2.3/lib/npm/cli.js"),
        E::Dir("pkg-1.2.3/rg-dir/"),
        E::File("README", b"outside root", 0o644),
    ])
}

fn url_spec(archive: &[u8]) -> EngineSpec {
    EngineSpec {
        version: "1.2.3".into(),
        source: Source::Url {
            url: "https://example.invalid/x.tgz".into(),
            sha256: hex::encode(Sha256::digest(archive)),
        },
        root: "pkg-1.2.3".into(),
        bin: "pkg-1.2.3/bin/tool".into(),
        extra_path: vec!["pkg-1.2.3/rg-dir".into()],
        team_id: None,
    }
}

fn npm_spec(archive: &[u8]) -> EngineSpec {
    let integrity = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(archive))
    );
    EngineSpec {
        source: Source::Npm {
            spec: "@fake/pkg@1.2.3".into(),
            integrity,
        },
        ..url_spec(archive)
    }
}

/// Tiny HTTP/1.1 server: serves `body` (cut to `send` bytes, but advertising
/// the full length) and counts requests.
async fn serve(body: Vec<u8>, send: Option<usize>) -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            h.fetch_add(1, Ordering::SeqCst);
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let mut req = Vec::new();
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    req.extend_from_slice(&buf[..n]);
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body[..send.unwrap_or(body.len())]).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/archive.tgz"), hits)
}

fn test_opts(url: String) -> InstallOptions {
    InstallOptions {
        url,
        limits: Limits::default(),
        verify_codesign: false,
        use_env_proxy: false,
    }
}

type Events = Arc<Mutex<Vec<InstallProgress>>>;

async fn run_install(
    root: &Path,
    spec: &EngineSpec,
    opts: &InstallOptions,
) -> (Result<PathBuf, EngineError>, Events) {
    let events: Events = Arc::default();
    let ev = events.clone();
    let cb = move |p: InstallProgress| ev.lock().unwrap().push(p);
    let r = install_in(
        root,
        Engine::Node,
        spec,
        opts,
        &CancellationToken::new(),
        &cb,
    )
    .await;
    (r, events)
}

/// Nothing got activated: no version dir, no leftovers in the engine dir.
fn assert_nothing_installed(root: &Path) {
    let dir = engine_dir_in(root, Engine::Node);
    assert!(!dir.join("1.2.3").exists(), "version dir must not exist");
    let left: Vec<_> = fs::read_dir(&dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        left.iter().all(|n| n == LOCK_FILE),
        "unexpected leftovers: {left:?}"
    );
}

fn mode(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

// ------------------------------------------------------------------ tests --

#[tokio::test]
async fn installs_url_source_with_sha256() {
    let root = tmp_root("ok-url");
    let archive = good_archive();
    let spec = url_spec(&archive);
    let (url, _) = serve(archive, None).await;
    let (r, events) = run_install(&root, &spec, &test_opts(url)).await;
    let dir = r.unwrap();

    assert_eq!(dir, version_dir_in(&root, Engine::Node, "1.2.3"));
    let bin = dir.join("bin/tool");
    assert!(is_executable(&bin));
    assert_eq!(mode(&bin), 0o755);
    assert_eq!(mode(&dir.join("lib/npm/cli.js")), 0o644);
    assert_eq!(
        fs::read_link(dir.join("bin/npm")).unwrap(),
        PathBuf::from("../lib/npm/cli.js")
    );
    assert_eq!(fs::read(dir.join("bin/npm")).unwrap(), b"console.log(1)\n");
    assert_eq!(
        fs::read(dir.join("lib/npm/cli-copy.js")).unwrap(),
        b"console.log(1)\n"
    );
    assert!(dir.join("rg-dir").is_dir());
    assert!(!dir.join("README").exists() && !dir.join("pkg-1.2.3").exists());
    assert!(dir.join(LAST_USED_FILE).is_file());
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&engine_dir_in(&root, Engine::Node)), 0o700);
    assert_eq!(mode(&dir), 0o700);

    let phases: Vec<_> = events.lock().unwrap().iter().map(|p| p.phase).collect();
    for ph in [
        InstallPhase::Downloading,
        InstallPhase::Verifying,
        InstallPhase::Extracting,
        InstallPhase::Finalizing,
    ] {
        assert!(phases.contains(&ph), "missing {ph:?} in {phases:?}");
    }
    assert!(events
        .lock()
        .unwrap()
        .iter()
        .all(|p| p.engine == Engine::Node && p.version == "1.2.3"));
    // only the version dir + lock remain
    let names: Vec<_> = fs::read_dir(engine_dir_in(&root, Engine::Node))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn installs_npm_source_with_sri_sha512() {
    let root = tmp_root("ok-npm");
    let archive = good_archive();
    let spec = npm_spec(&archive);
    let (url, _) = serve(archive, None).await;
    let (r, _) = run_install(&root, &spec, &test_opts(url)).await;
    assert!(is_executable(&r.unwrap().join("bin/tool")));
    fs::remove_dir_all(root).ok();
}

#[test]
fn download_urls() {
    let m = manifest::manifest();
    assert_eq!(
        download_url(&m.claude),
        "https://registry.npmjs.org/@anthropic-ai/claude-agent-sdk-darwin-arm64/-/claude-agent-sdk-darwin-arm64-0.3.346.tgz"
    );
    assert_eq!(
        download_url(&m.codex),
        "https://registry.npmjs.org/@openai/codex/-/codex-0.177.4-darwin-arm64.tgz"
    );
    assert!(download_url(&m.node).starts_with("https://nodejs.org/dist/"));
}

#[tokio::test]
async fn hash_mismatch_rejected_for_both_sources() {
    let archive = good_archive();
    let other = tgz(&[E::File("x", b"y", 0o644)]);
    for spec in [url_spec(&other), npm_spec(&other)] {
        let root = tmp_root("hash");
        let (url, _) = serve(archive.clone(), None).await;
        let (r, _) = run_install(&root, &spec, &test_opts(url)).await;
        assert_eq!(r.unwrap_err().code(), "engine_integrity_mismatch");
        assert_nothing_installed(&root);
        fs::remove_dir_all(root).ok();
    }
}

#[tokio::test]
async fn interrupted_download_activates_nothing() {
    let root = tmp_root("cut");
    let archive = good_archive();
    let spec = url_spec(&archive);
    let (url, _) = serve(archive.clone(), Some(archive.len() / 2)).await;
    let (r, _) = run_install(&root, &spec, &test_opts(url)).await;
    assert_eq!(r.unwrap_err().code(), "engine_download_failed");
    assert_nothing_installed(&root);

    // HTTP error status
    let (r, _) = run_install(&root, &spec, &test_opts("http://127.0.0.1:1/x.tgz".into())).await;
    assert_eq!(r.unwrap_err().code(), "engine_download_failed");
    assert_nothing_installed(&root);
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn unsafe_archive_through_install_activates_nothing() {
    let root = tmp_root("unsafe-install");
    let archive = tgz(&[
        E::File("pkg-1.2.3/bin/tool", SCRIPT_OK, 0o755),
        E::Dir("pkg-1.2.3/rg-dir/"),
        E::Sym("pkg-1.2.3/evil", "../../../../etc"),
    ]);
    let spec = url_spec(&archive);
    let (url, _) = serve(archive, None).await;
    let (r, _) = run_install(&root, &spec, &test_opts(url)).await;
    assert_eq!(r.unwrap_err().code(), "engine_unsafe_archive");
    assert_nothing_installed(&root);
    fs::remove_dir_all(root).ok();
}

fn extract_bytes(bytes: &[u8], root: &str, limits: Limits) -> (Result<(), Reject>, PathBuf) {
    let base = tmp_root("extract");
    let archive = base.join("a.tgz");
    fs::write(&archive, bytes).unwrap();
    let dest = base.join("out");
    let r = extract(&archive, &dest, root, &limits, &CancellationToken::new());
    (r, base)
}

fn assert_unsafe(entries: &[E], why: &str) {
    let (r, base) = extract_bytes(&tgz(entries), "pkg", Limits::default());
    match r {
        Err(Reject::Unsafe(_)) => {}
        other => panic!("{why}: expected Unsafe, got {other:?}"),
    }
    // nothing written beside `out`
    let names: Vec<_> = fs::read_dir(&base)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let mut names = names;
    names.sort();
    assert_eq!(names, vec!["a.tgz", "out"], "{why}");
    fs::remove_dir_all(base).ok();
}

#[test]
fn rejects_path_traversal_and_absolute_paths() {
    assert_unsafe(&[E::File("pkg/../evil", b"x", 0o644)], "dotdot");
    assert_unsafe(&[E::File("pkg/a/../../evil", b"x", 0o644)], "nested dotdot");
    assert_unsafe(&[E::File("/tmp/devdy-evil", b"x", 0o644)], "absolute");
    // outside `root` still poisons the archive
    assert_unsafe(
        &[E::File("other/../../evil", b"x", 0o644)],
        "dotdot outside root",
    );
}

#[test]
fn rejects_symlinks_leaving_the_dir() {
    assert_unsafe(&[E::Sym("pkg/l", "/etc/passwd")], "absolute symlink");
    assert_unsafe(&[E::Sym("pkg/l", "../../etc")], "relative escape");
    // escapes `dest` (the stripped root) though it stays inside the archive
    assert_unsafe(&[E::Sym("pkg/l", "../other")], "escape of root");
    assert_unsafe(&[E::Sym("other/l", "../../x")], "escape outside root");
    // write through a symlink
    assert_unsafe(
        &[
            E::Dir("pkg/d/"),
            E::Sym("pkg/l", "d"),
            E::File("pkg/l/f", b"x", 0o644),
        ],
        "write through symlink",
    );
}

#[test]
fn rejects_symlink_chains() {
    // `up` -> root (fine alone); `esc` -> up/.. is lexically inside but
    // really resolves to the parent of the install dir.
    assert_unsafe(
        &[
            E::Dir("pkg/sub/"),
            E::Sym("pkg/sub/up", ".."),
            E::Sym("pkg/esc", "sub/up/.."),
        ],
        "chain via ..",
    );
    // fine when written (d/up missing → lexical), turned into an escape by a
    // later entry: only the final re-check catches it
    assert_unsafe(
        &[
            E::Sym("pkg/a", "d/up/.."),
            E::Dir("pkg/d/"),
            E::Sym("pkg/d/up", ".."),
        ],
        "late chain",
    );
    // loop
    assert_unsafe(
        &[E::Sym("pkg/a", "b/x"), E::Sym("pkg/b", "a")],
        "symlink loop",
    );
}

#[test]
fn rejects_bad_hardlinks() {
    assert_unsafe(
        &[E::File("other/f", b"x", 0o644), E::Hard("pkg/h", "other/f")],
        "hardlink outside root",
    );
    assert_unsafe(&[E::Hard("pkg/h", "/etc/passwd")], "absolute hardlink");
    assert_unsafe(
        &[E::Hard("pkg/h", "pkg/../../etc/passwd")],
        "dotdot hardlink",
    );
    assert_unsafe(&[E::Hard("pkg/h", "pkg/missing")], "hardlink to nothing");
    assert_unsafe(
        &[
            E::Dir("pkg/d/"),
            E::Sym("pkg/s", "d"),
            E::Hard("pkg/h", "pkg/s"),
        ],
        "hardlink to symlink",
    );
}

#[test]
fn rejects_special_files_and_duplicates() {
    assert_unsafe(&[E::Fifo("pkg/fifo")], "fifo");
    assert_unsafe(&[E::Char("pkg/tty")], "char device");
    assert_unsafe(&[E::Char("other/tty")], "char device outside root");
    assert_unsafe(
        &[E::File("pkg/f", b"a", 0o644), E::File("pkg/f", b"b", 0o644)],
        "duplicate",
    );
    assert_unsafe(
        &[E::Sym("pkg/f", "g"), E::File("pkg/f", b"b", 0o644)],
        "file over symlink",
    );
}

#[test]
fn enforces_limits() {
    let small = Limits {
        max_download_bytes: 1 << 20,
        max_total_bytes: 10,
        max_entries: 3,
    };
    let (r, base) = extract_bytes(&tgz(&[E::File("pkg/big", &[0u8; 11], 0o644)]), "pkg", small);
    assert!(
        matches!(r, Err(Reject::Unsafe(ref m)) if m.contains("larger")),
        "{r:?}"
    );
    fs::remove_dir_all(base).ok();
    let many = tgz(&[
        E::Dir("pkg/a/"),
        E::Dir("pkg/b/"),
        E::Dir("pkg/c/"),
        E::Dir("pkg/d/"),
    ]);
    let (r, base) = extract_bytes(&many, "pkg", small);
    assert!(
        matches!(r, Err(Reject::Unsafe(ref m)) if m.contains("entries")),
        "{r:?}"
    );
    fs::remove_dir_all(base).ok();
    assert_eq!(Limits::default().max_entries, 50_000);
    assert_eq!(Limits::default().max_total_bytes, 1536 * 1024 * 1024);
}

#[test]
fn strips_setuid_and_world_write() {
    let (r, base) = extract_bytes(
        &tgz(&[
            E::File("pkg/s", b"x", 0o6777),
            E::File("pkg/r", b"x", 0o400),
        ]),
        "pkg",
        Limits::default(),
    );
    r.unwrap();
    assert_eq!(mode(&base.join("out/s")), 0o755);
    assert_eq!(mode(&base.join("out/r")), 0o600);
    fs::remove_dir_all(base).ok();
}

#[tokio::test]
async fn existing_version_is_not_overwritten() {
    let root = tmp_root("reinstall");
    let archive = good_archive();
    let spec = url_spec(&archive);
    let (url, hits) = serve(archive, None).await;
    let dir = run_install(&root, &spec, &test_opts(url.clone()))
        .await
        .0
        .unwrap();
    use std::os::unix::fs::MetadataExt;
    let ino = fs::metadata(dir.join("bin/tool")).unwrap().ino();
    fs::write(dir.join("marker"), "in use").unwrap();

    let again = run_install(&root, &spec, &test_opts(url)).await.0.unwrap();
    assert_eq!(again, dir);
    assert_eq!(hits.load(Ordering::SeqCst), 1, "no second download");
    assert_eq!(fs::metadata(dir.join("bin/tool")).unwrap().ino(), ino);
    assert!(dir.join("marker").exists());
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn broken_version_dir_is_replaced() {
    let root = tmp_root("broken");
    let archive = good_archive();
    let spec = url_spec(&archive);
    let stale = version_dir_in(&root, Engine::Node, "1.2.3");
    fs::create_dir_all(stale.join("bin")).unwrap();
    fs::write(stale.join("junk"), "x").unwrap();
    let (url, _) = serve(archive, None).await;
    let dir = run_install(&root, &spec, &test_opts(url)).await.0.unwrap();
    assert!(is_executable(&dir.join("bin/tool")));
    assert!(!dir.join("junk").exists());
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn leased_broken_version_dir_is_kept() {
    let root = tmp_root("brokenleased");
    let archive = good_archive();
    let spec = url_spec(&archive);
    let stale = version_dir_in(&root, Engine::Node, "1.2.3");
    fs::create_dir_all(stale.join(crate::engines::LEASES_DIR)).unwrap();
    // A pid-only lease of launchd (always alive): something still runs it.
    fs::write(stale.join(crate::engines::LEASES_DIR).join("1-1"), "").unwrap();
    fs::write(stale.join("junk"), "x").unwrap();
    let (url, hits) = serve(archive, None).await;
    let err = run_install(&root, &spec, &test_opts(url))
        .await
        .0
        .unwrap_err();
    assert_eq!(err.code(), "engine_broken");
    assert!(stale.join("junk").exists(), "a leased dir is never deleted");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn version_probe_must_match() {
    let root = tmp_root("version");
    let archive = tgz(&[
        E::File("pkg-1.2.3/bin/tool", b"#!/bin/sh\necho 1.2.30\n", 0o755),
        E::Dir("pkg-1.2.3/rg-dir/"),
    ]);
    let spec = url_spec(&archive);
    let (url, _) = serve(archive, None).await;
    let (r, _) = run_install(&root, &spec, &test_opts(url)).await;
    let e = r.unwrap_err();
    assert_eq!(e.code(), "engine_version_mismatch");
    assert!(e.to_string().contains("1.2.30"));
    assert_nothing_installed(&root);
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn version_probe_runs_with_clean_env() {
    let root = tmp_root("env");
    let script = b"#!/bin/sh\n[ -z \"$GH_TOKEN$GIT_CONFIG_COUNT$DEVDY_SECRET\" ] && echo v1.2.3\n";
    let archive = tgz(&[
        E::File("pkg-1.2.3/bin/tool", script, 0o755),
        E::Dir("pkg-1.2.3/rg-dir/"),
    ]);
    let spec = url_spec(&archive);
    let (url, _) = serve(archive, None).await;
    // Set in this process; must not reach the probe.
    std::env::set_var("DEVDY_SECRET", "s3cr3t");
    let (r, _) = run_install(&root, &spec, &test_opts(url)).await;
    std::env::remove_var("DEVDY_SECRET");
    r.unwrap();
    fs::remove_dir_all(root).ok();
}

#[test]
fn version_token_matching() {
    assert!(reports_version("2.1.346 (Claude Code)\n", "2.1.346"));
    assert!(reports_version("codex-cli 0.177.4\n", "0.177.4"));
    assert!(reports_version("v26.15.0\n", "26.15.0"));
    assert!(!reports_version("2.1.3460\n", "2.1.346"));
    assert!(!reports_version("12.1.346\n", "2.1.346"));
    assert!(!reports_version("", "2.1.346"));
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn codesign_rejects_unsigned_binary() {
    let root = tmp_root("codesign");
    let archive = good_archive();
    let mut spec = url_spec(&archive);
    spec.team_id = Some("Q6L2SF6YDW".into());
    let (url, _) = serve(archive, None).await;
    let mut opts = test_opts(url);
    opts.verify_codesign = true;
    let (r, _) = run_install(&root, &spec, &opts).await;
    assert_eq!(r.unwrap_err().code(), "engine_codesign_failed");
    assert_nothing_installed(&root);

    // A system binary is validly signed, but by Apple, not the pinned team.
    let e = verify_codesign(
        Engine::Node,
        Path::new("/bin/ls"),
        Some("Q6L2SF6YDW"),
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code(), "engine_codesign_failed");
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn concurrent_installs_download_once() {
    let root = tmp_root("concurrent");
    let archive = good_archive();
    let spec = url_spec(&archive);
    let (url, hits) = serve(archive, None).await;
    let opts = test_opts(url);
    let (a, b) = tokio::join!(
        run_install(&root, &spec, &opts),
        run_install(&root, &spec, &opts)
    );
    assert_eq!(a.0.unwrap(), b.0.unwrap());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn waits_for_lock_held_elsewhere_and_is_cancellable() {
    let root = tmp_root("lock");
    let archive = good_archive();
    let spec = url_spec(&archive);
    let (url, hits) = serve(archive, None).await;
    let edir = engine_dir_in(&root, Engine::Node);
    fs::create_dir_all(&edir).unwrap();

    // A separate open file description behaves like another process for flock.
    let other = open_lock(&edir).unwrap();
    assert!(try_flock(&other).unwrap());
    assert!(is_installing_in(&root, Engine::Node));

    let cancel = CancellationToken::new();
    let task = {
        let (root, spec, opts, cancel) = (
            root.clone(),
            spec.clone(),
            test_opts(url.clone()),
            cancel.clone(),
        );
        tokio::spawn(async move {
            install_in(&root, Engine::Node, &spec, &opts, &cancel, &|_| {}).await
        })
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!task.is_finished(), "must wait for the lock");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    cancel.cancel();
    assert_eq!(task.await.unwrap().unwrap_err().code(), "engine_cancelled");

    // Released lock → install proceeds.
    drop(other);
    assert!(!is_installing_in(&root, Engine::Node));
    run_install(&root, &spec, &test_opts(url)).await.0.unwrap();
    fs::remove_dir_all(root).ok();
}

#[test]
fn lock_is_exclusive_across_processes() {
    // `/usr/bin/perl` ships with macOS; skip quietly elsewhere.
    let perl = Path::new("/usr/bin/perl");
    if !perl.exists() {
        return;
    }
    let root = tmp_root("lock-proc");
    let edir = engine_dir_in(&root, Engine::Codex);
    fs::create_dir_all(&edir).unwrap();
    let lock = open_lock(&edir).unwrap();
    assert!(try_flock(&lock).unwrap());
    let probe = |path: &Path| {
        std::process::Command::new(perl)
            .args([
                "-MFcntl=:flock",
                "-e",
                "open(my $f, '<', $ARGV[0]) or die; exit(flock($f, LOCK_EX|LOCK_NB) ? 0 : 3)",
            ])
            .arg(path)
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(
        probe(&edir.join(LOCK_FILE)),
        Some(3),
        "held by us → child blocked"
    );
    drop(lock);
    assert_eq!(
        probe(&edir.join(LOCK_FILE)),
        Some(0),
        "released → child gets it"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn cleanup_removes_orphans_unless_locked() {
    let root = tmp_root("cleanup");
    let edir = engine_dir_in(&root, Engine::Claude);
    fs::create_dir_all(edir.join(".tmp-abc/extracted/bin")).unwrap();
    fs::create_dir_all(edir.join("2.1.346")).unwrap();
    fs::write(edir.join(".tmp-file"), "x").unwrap();

    let held = open_lock(&edir).unwrap();
    assert!(try_flock(&held).unwrap());
    assert_eq!(
        cleanup_orphan_tmp_in(&root),
        0,
        "install in progress is left alone"
    );
    assert!(edir.join(".tmp-abc").exists());
    drop(held);

    assert_eq!(cleanup_orphan_tmp_in(&root), 2);
    assert!(!edir.join(".tmp-abc").exists() && !edir.join(".tmp-file").exists());
    assert!(edir.join("2.1.346").is_dir(), "versions untouched");
    fs::remove_dir_all(root).ok();
}

#[test]
fn cleanup_restores_a_leased_gc_leftover() {
    let root = tmp_root("cleanupgc");
    let edir = engine_dir_in(&root, Engine::Codex);
    let id = uuid::Uuid::new_v4().simple().to_string();
    let leased = edir.join(format!(".tmp-gc-1.0.0-{id}"));
    fs::create_dir_all(leased.join(crate::engines::LEASES_DIR)).unwrap();
    fs::write(leased.join(crate::engines::LEASES_DIR).join("1-1"), "").unwrap();
    let unleased = edir.join(format!(".tmp-gc-0.9.0-{id}"));
    fs::create_dir_all(&unleased).unwrap();

    assert_eq!(
        cleanup_orphan_tmp_in(&root),
        1,
        "only the unleased leftover goes"
    );
    assert!(!unleased.exists() && !leased.exists());
    assert!(edir
        .join("1.0.0")
        .join(crate::engines::LEASES_DIR)
        .join("1-1")
        .exists());
    fs::remove_dir_all(root).ok();
}

/// Real network install of the pinned claude, codex and node into a scratch
/// store, with codesign + Team ID + `--version`. Run by hand:
/// `cargo test --manifest-path src-tauri/Cargo.toml real_install -- --ignored --nocapture`
#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore]
async fn real_install_from_network() {
    let root = tmp_root("real");
    for engine in Engine::ALL {
        let spec = manifest::spec(engine);
        let t = std::time::Instant::now();
        let dir = install_in(
            &root,
            engine,
            spec,
            &InstallOptions::for_spec(spec),
            &CancellationToken::new(),
            &|_| {},
        )
        .await
        .unwrap_or_else(|e| panic!("{engine}: {e} ({})", e.code()));
        let lease = super::super::resolve_in(&root, engine).unwrap();
        assert_eq!(lease.root, dir);
        for p in &lease.extra_path {
            assert!(p.is_dir(), "{engine}: {}", p.display());
        }
        println!(
            "{engine} {} installed in {:?} at {}",
            spec.version,
            t.elapsed(),
            dir.display()
        );
        // second call is a no-op
        assert_eq!(
            install_in(
                &root,
                engine,
                spec,
                &InstallOptions::for_spec(spec),
                &CancellationToken::new(),
                &|_| {}
            )
            .await
            .unwrap(),
            dir
        );
    }
    fs::remove_dir_all(root).ok();
}
