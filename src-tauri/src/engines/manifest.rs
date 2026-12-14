//! The pinned engine manifest (`src-tauri/engines.json`), embedded at compile
//! time. It is the single source of truth for *which* version of each engine
//! this build of Devdy runs, and how to fetch and check it.
//!
//! The file is written by `scripts/engines-manifest.mjs update` (reviewed in a
//! PR) and checked offline by `engines-manifest.mjs verify`; the validation
//! rules here and in that script must stay in sync.
//!
//! ## Path conventions
//!
//! `root`, `bin` and `extraPath` are written **as they appear inside the
//! archive** (e.g. `package/claude`). The installer (U2) extracts only the
//! `root` subtree into `~/.devdy/engines/<engine>/<version>/`, so on disk a
//! path lives at `<version_dir>/<path with the root prefix stripped>`. Use
//! [`EngineSpec::bin_rel`] / [`EngineSpec::extra_path_rel`] /
//! [`EngineSpec::strip_root`] instead of re-deriving that.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use base64::Engine as _;
use serde::Deserialize;

use super::{Engine, PLATFORM};

/// Raw manifest text, embedded so a release can never drift from its pins.
pub const MANIFEST_JSON: &str = include_str!("../../engines.json");

/// Validated manifest for this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Always [`PLATFORM`] (`darwin-arm64`): the only supported target.
    pub platform: String,
    pub claude: EngineSpec,
    pub codex: EngineSpec,
    pub node: EngineSpec,
}

impl Manifest {
    /// The pin for one engine.
    pub fn get(&self, engine: Engine) -> &EngineSpec {
        match engine {
            Engine::Claude => &self.claude,
            Engine::Codex => &self.codex,
            Engine::Node => &self.node,
        }
    }
}

/// Where an engine's archive comes from and how its bytes are checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// An npm tarball. `spec` is `<name>@<version>`; `integrity` is the
    /// registry's SRI string (`sha512-<base64>`) of the `.tgz`.
    Npm { spec: String, integrity: String },
    /// A plain HTTPS download; `sha256` is lowercase hex of the archive.
    Url { url: String, sha256: String },
}

impl Source {
    /// The npm package name (without the version) for an [`Source::Npm`].
    pub fn npm_name(&self) -> Option<&str> {
        match self {
            Source::Npm { spec, .. } => split_npm_spec(spec).map(|(n, _)| n),
            Source::Url { .. } => None,
        }
    }

    /// The npm package version for an [`Source::Npm`] (may differ from the
    /// engine version: claude ships in the SDK's platform package).
    pub fn npm_version(&self) -> Option<&str> {
        match self {
            Source::Npm { spec, .. } => split_npm_spec(spec).map(|(_, v)| v),
            Source::Url { .. } => None,
        }
    }

    /// Raw expected digest bytes: sha512 (64 bytes) for npm, sha256 (32
    /// bytes) for URL sources. Validation guarantees this decodes.
    pub fn expected_digest(&self) -> Vec<u8> {
        match self {
            Source::Npm { integrity, .. } => decode_integrity(integrity).unwrap_or_default(),
            Source::Url { sha256, .. } => hex::decode(sha256).unwrap_or_default(),
        }
    }
}

/// One engine's pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineSpec {
    /// Exact version the binary reports (`claude --version` → `2.1.346`,
    /// `codex --version` → `0.177.4`, `node --version` → `v26.15.0`, compared
    /// without the leading `v`). Also names the on-disk version directory.
    pub version: String,
    pub source: Source,
    /// Archive-relative subtree that becomes the version directory. Empty
    /// means "the whole archive".
    pub root: String,
    /// Archive-relative path of the executable (under `root`).
    pub bin: String,
    /// Archive-relative directories (under `root`) to prepend to the engine's
    /// `PATH` (codex: the directory holding its bundled `rg`).
    pub extra_path: Vec<String>,
    /// Apple Developer Team ID the binary must be signed with
    /// (`codesign -dv` → `TeamIdentifier`). Required for claude and codex;
    /// `None` is allowed for node only, should a release ever ship unsigned —
    /// the installer then skips the Team ID check.
    pub team_id: Option<String>,
}

impl EngineSpec {
    /// Strip the `root` prefix from an archive-relative path, giving the path
    /// relative to the version directory. Validation guarantees every
    /// manifest path is under `root`.
    pub fn strip_root(&self, archive_rel: &str) -> PathBuf {
        let p = Path::new(archive_rel);
        if self.root.is_empty() {
            return p.to_path_buf();
        }
        p.strip_prefix(&self.root).unwrap_or(p).to_path_buf()
    }

    /// Executable path relative to the version directory.
    pub fn bin_rel(&self) -> PathBuf {
        self.strip_root(&self.bin)
    }

    /// Extra `PATH` directories relative to the version directory.
    pub fn extra_path_rel(&self) -> Vec<PathBuf> {
        self.extra_path.iter().map(|p| self.strip_root(p)).collect()
    }
}

/// Why a manifest was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid engines manifest: {0}")]
pub struct ManifestError(pub String);

/// The embedded manifest, parsed once. Panics only if `engines.json` is
/// malformed, which the unit tests and `engines-manifest.mjs verify` (run in
/// CI) rule out before a build ships.
pub fn manifest() -> &'static Manifest {
    static CELL: OnceLock<Manifest> = OnceLock::new();
    CELL.get_or_init(|| parse(MANIFEST_JSON).expect("embedded engines.json is invalid"))
}

/// Shorthand for `manifest().get(engine)`.
pub fn spec(engine: Engine) -> &'static EngineSpec {
    manifest().get(engine)
}

// ---------------------------------------------------------------- parsing --

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    platform: String,
    claude: RawSpec,
    codex: RawSpec,
    node: RawSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawSpec {
    version: String,
    npm: Option<String>,
    integrity: Option<String>,
    url: Option<String>,
    sha256: Option<String>,
    #[serde(default)]
    root: String,
    bin: String,
    #[serde(default)]
    extra_path: Vec<String>,
    team_id: Option<String>,
}

/// Parse and validate manifest text.
pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
    let raw: RawManifest =
        serde_json::from_str(text).map_err(|e| ManifestError(format!("json: {e}")))?;
    if raw.platform != PLATFORM {
        return Err(ManifestError(format!(
            "platform must be \"{PLATFORM}\", got \"{}\"",
            raw.platform
        )));
    }
    Ok(Manifest {
        platform: raw.platform,
        claude: validate_spec(Engine::Claude, raw.claude)?,
        codex: validate_spec(Engine::Codex, raw.codex)?,
        node: validate_spec(Engine::Node, raw.node)?,
    })
}

fn validate_spec(engine: Engine, raw: RawSpec) -> Result<EngineSpec, ManifestError> {
    let err = |msg: String| ManifestError(format!("{}: {msg}", engine.as_str()));

    if !is_version(&raw.version) {
        return Err(err(format!(
            "version \"{}\" is not MAJOR.MINOR.PATCH",
            raw.version
        )));
    }

    let source = match (raw.npm, raw.integrity, raw.url, raw.sha256) {
        (Some(spec), Some(integrity), None, None) => {
            if split_npm_spec(&spec).is_none() {
                return Err(err(format!("npm \"{spec}\" is not <name>@<version>")));
            }
            if decode_integrity(&integrity).is_none() {
                return Err(err("integrity must be sha512-<base64 of 64 bytes>".into()));
            }
            Source::Npm { spec, integrity }
        }
        (None, None, Some(url), Some(sha256)) => {
            if !url.starts_with("https://") {
                return Err(err("url must be https".into()));
            }
            if sha256.len() != 64
                || !sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(err("sha256 must be 64 lowercase hex chars".into()));
            }
            Source::Url { url, sha256 }
        }
        _ => {
            return Err(err(
                "exactly one source is required: npm+integrity or url+sha256".into(),
            ))
        }
    };

    if !raw.root.is_empty() {
        check_rel_path(&raw.root).map_err(|m| err(format!("root: {m}")))?;
    }
    check_rel_path(&raw.bin).map_err(|m| err(format!("bin: {m}")))?;
    check_under_root(&raw.root, &raw.bin, true).map_err(|m| err(format!("bin: {m}")))?;
    for p in &raw.extra_path {
        check_rel_path(p).map_err(|m| err(format!("extraPath: {m}")))?;
        check_under_root(&raw.root, p, false).map_err(|m| err(format!("extraPath: {m}")))?;
    }

    if raw.team_id.is_none() && engine != Engine::Node {
        return Err(err("teamId is required".into()));
    }
    if let Some(team) = &raw.team_id {
        if team.len() != 10
            || !team
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Err(err(format!(
                "teamId \"{team}\" must be 10 uppercase alphanumerics"
            )));
        }
    }

    Ok(EngineSpec {
        version: raw.version,
        source,
        root: raw.root,
        bin: raw.bin,
        extra_path: raw.extra_path,
        team_id: raw.team_id,
    })
}

fn is_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// `@scope/name@1.2.3-tag` → (`@scope/name`, `1.2.3-tag`).
fn split_npm_spec(spec: &str) -> Option<(&str, &str)> {
    let at = spec.rfind('@').filter(|&i| i > 0)?;
    let (name, version) = (&spec[..at], &spec[at + 1..]);
    let name_ok = !name.is_empty()
        && name
            .trim_start_matches('@')
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b));
    let version_ok = version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.+".contains(&b));
    (name_ok && version_ok).then_some((name, version))
}

fn decode_integrity(s: &str) -> Option<Vec<u8>> {
    let b64 = s.strip_prefix("sha512-")?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    (bytes.len() == 64).then_some(bytes)
}

fn check_rel_path(p: &str) -> Result<(), String> {
    if p.is_empty() {
        return Err("empty path".into());
    }
    if p.contains('\\') || p.ends_with('/') {
        return Err(format!("\"{p}\" must use '/' and no trailing slash"));
    }
    for c in Path::new(p).components() {
        match c {
            Component::Normal(_) => {}
            _ => return Err(format!("\"{p}\" must be relative without '.' or '..'")),
        }
    }
    Ok(())
}

fn check_under_root(root: &str, p: &str, strict: bool) -> Result<(), String> {
    if root.is_empty() {
        return Ok(());
    }
    let rel = Path::new(p)
        .strip_prefix(root)
        .map_err(|_| format!("\"{p}\" is not under root \"{root}\""))?;
    if strict && rel.as_os_str().is_empty() {
        return Err(format!("\"{p}\" is the root itself"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA512: &str = "sha512-dgpZvJPNB1QwztBSXsibH6nCFCc/XqT5+VI+GFxXle87+dU3HsWCSfA4aRPDkZnNxNBP1JQgnYJPfcNAjhmxLA==";
    const SHA256: &str = "6de622de10ad1bd66a25d6d5d9cef09aafc9b9985a79e83dfa0d52f0c93be406";

    fn doc(claude: serde_json::Value) -> String {
        serde_json::json!({
            "platform": "darwin-arm64",
            "claude": claude,
            "codex": { "version": "0.1.0", "npm": "@openai/codex@0.1.0-darwin-arm64", "integrity": SHA512,
                       "root": "package/vendor", "bin": "package/vendor/bin/codex",
                       "extraPath": ["package/vendor/codex-path"], "teamId": "2DC432GLL2" },
            "node": { "version": "1.2.3", "url": "https://nodejs.org/x.tar.gz", "sha256": SHA256,
                      "bin": "node/bin/node", "teamId": null }
        })
        .to_string()
    }

    fn claude_ok() -> serde_json::Value {
        serde_json::json!({ "version": "2.1.0", "npm": "@anthropic-ai/pkg@0.3.1", "integrity": SHA512,
                            "root": "package", "bin": "package/claude", "teamId": "Q6L2SF6YDW" })
    }

    fn with(patch: serde_json::Value) -> String {
        let mut c = claude_ok();
        for (k, v) in patch.as_object().unwrap() {
            if v.is_null() {
                c.as_object_mut().unwrap().remove(k);
            } else {
                c[k] = v.clone();
            }
        }
        doc(c)
    }

    #[test]
    fn embedded_manifest_is_valid() {
        let m = parse(MANIFEST_JSON).expect("engines.json parses");
        assert_eq!(m.platform, "darwin-arm64");
        assert_eq!(manifest(), &m);
        for e in Engine::ALL {
            let s = m.get(e);
            assert!(s.team_id.is_some(), "{e:?} has a team id");
            assert!(!s.bin_rel().as_os_str().is_empty());
        }
        assert!(matches!(m.node.source, Source::Url { .. }));
        assert_eq!(m.claude.bin_rel(), PathBuf::from("claude"));
        assert_eq!(m.codex.bin_rel(), PathBuf::from("bin/codex"));
        assert_eq!(m.codex.extra_path_rel(), vec![PathBuf::from("codex-path")]);
        assert_eq!(m.node.bin_rel(), PathBuf::from("bin/node"));
        assert_eq!(
            m.claude.source.npm_name(),
            Some("@anthropic-ai/claude-agent-sdk-darwin-arm64")
        );
        assert_eq!(m.codex.source.npm_version(), Some("0.177.4-darwin-arm64"));
        assert_eq!(m.claude.source.expected_digest().len(), 64);
        assert_eq!(m.node.source.expected_digest().len(), 32);
    }

    #[test]
    fn accepts_minimal_valid_doc() {
        let m = parse(&doc(claude_ok())).unwrap();
        assert_eq!(m.node.team_id, None);
        assert_eq!(m.node.root, "");
        assert_eq!(m.node.bin_rel(), PathBuf::from("node/bin/node"));
    }

    #[test]
    fn rejects_bad_fields() {
        let cases = [
            serde_json::json!({ "version": "2.1" }),
            serde_json::json!({ "version": "v2.1.0" }),
            serde_json::json!({ "integrity": "sha256-abc" }),
            serde_json::json!({ "integrity": "sha512-AAAA" }),
            serde_json::json!({ "integrity": null }),
            serde_json::json!({ "url": "https://x/y.tgz" }),
            serde_json::json!({ "npm": "no-version" }),
            serde_json::json!({ "bin": "/abs/claude" }),
            serde_json::json!({ "bin": "package/../claude" }),
            serde_json::json!({ "bin": "other/claude" }),
            serde_json::json!({ "bin": "package" }),
            serde_json::json!({ "extraPath": ["../rg"] }),
            serde_json::json!({ "teamId": null }),
            serde_json::json!({ "teamId": "short" }),
            serde_json::json!({ "teamId": "q6l2sf6ydw" }),
            serde_json::json!({ "unknownKey": 1 }),
        ];
        for patch in cases {
            assert!(
                parse(&with(patch.clone())).is_err(),
                "should reject {patch}"
            );
        }
    }

    #[test]
    fn rejects_wrong_platform_and_http_url() {
        let mut v: serde_json::Value = serde_json::from_str(&doc(claude_ok())).unwrap();
        v["platform"] = "darwin-x64".into();
        assert!(parse(&v.to_string()).is_err());
        let mut v: serde_json::Value = serde_json::from_str(&doc(claude_ok())).unwrap();
        v["node"]["url"] = "http://nodejs.org/x.tar.gz".into();
        assert!(parse(&v.to_string()).is_err());
        v["node"]["url"] = "https://nodejs.org/x.tar.gz".into();
        v["node"]["sha256"] = SHA256.to_uppercase().into();
        assert!(parse(&v.to_string()).is_err());
    }

    #[test]
    fn npm_spec_split() {
        assert_eq!(split_npm_spec("@a/b@1.2.3-x"), Some(("@a/b", "1.2.3-x")));
        assert_eq!(split_npm_spec("b@1.0.0"), Some(("b", "1.0.0")));
        assert_eq!(split_npm_spec("@a/b"), None);
        assert_eq!(split_npm_spec("b@latest"), None);
    }
}
