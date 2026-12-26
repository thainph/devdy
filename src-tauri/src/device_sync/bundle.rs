//! The data a device sync carries: built on the source device, opened on the one pulling it.
//!
//! Built from the settings backup's collectors (`commands::settings_backup`) for the categories
//! the user ticked, serialized as JSON, zlib-compressed and then sealed as a whole with
//! XChaCha20-Poly1305 under a 32-byte key the transport derives from the master password. Secrets
//! (PATs, MCP env/header values, Google tokens, SSH passphrases, managed keys) travel raw inside
//! the sealed bundle; the secret notes vault stays sealed under its own vault password. Claude,
//! AWS, Azure and Cloudflare accounts carry metadata only (a Cloudflare account dir, which holds
//! the wrangler refresh token, never enters the bundle).
//!
//! The puller compares it item by item with its own data and the last sync's base, then writes
//! only what changed (`device_sync::plan`). A project the matcher found here
//! (`device_sync::project_match`: remembered mapping, shared repo, then name) gets exactly the
//! source's name, settings, links and repos (keeping its own path); one found nowhere is created
//! at the source's path moved under this machine's home (no folder is created, nothing cloned).

use crate::commands::mcp;
use crate::commands::settings_backup::{
    self as backup, Bundle, LinkWarning, ProjectApply, ProjectEntry, SecretPayload, Upsert,
};
use crate::db::Db;
use crate::device_sync::plan::sections_of;
use crate::device_sync::transport::{ERR_BUNDLE_CORRUPT, ERR_BUNDLE_VERSION, ERR_TOO_LARGE};
use dryoc::classic::crypto_aead_xchacha20poly1305_ietf::{
    crypto_aead_xchacha20poly1305_ietf_decrypt, crypto_aead_xchacha20poly1305_ietf_encrypt, Nonce,
};
use dryoc::rng::copy_randombytes;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use tauri::AppHandle;

const FORMAT: &str = "devdy-device-sync";
const VERSION: u32 = 1;
/// Bound into the AEAD tag so a sealed bundle can't be replayed as anything else.
const AAD: &[u8] = b"devdy-device-sync:v1";
/// Leading bytes of a sealed bundle (format + version), checked before decrypting.
const MAGIC: &[u8; 4] = b"DDS1";
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Cap on the payload JSON, enforced by both sides: twice the largest bundle the transport
/// carries, so a corrupted (or hostile) stream can't exhaust memory on the puller.
const MAX_PLAIN_LEN: u64 = 2 * crate::device_sync::transport::MAX_BUNDLE_BYTES;

/// What to pull. (Older builds also sent a `mirror` flag; it is ignored.)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncCategories {
    pub todos: bool,
    pub notes: bool,
    pub secret_notes: bool,
    pub slack_threads: bool,
    pub skills_rules: bool,
    pub projects: bool,
    pub settings: bool,
    pub mcp_servers: bool,
    pub vps_servers: bool,
    pub accounts: bool,
    /// Not a category: leave the user's own SSH key files (`~/.ssh`…) of VPS servers out of the
    /// bundle (only their path travels). Default `false`: carried, as older pullers expect.
    pub skip_personal_ssh_keys: bool,
}

/// One line of the sync report, as a stable `code` + `params` the UI translates:
///
/// - `project_folder_missing` {project, path}: settings and links saved, nothing written to disk
/// - `link_target_missing` {project, kind, name}: the project links to something not here
/// - `link_failed` {project, name, error}
/// - `project_failed` {project, error}
/// - `item_failed` {section, name, error}
/// - `project_sync_failed` {section, name, detail}: updated skill / rule not refreshed in a project
/// - `delete_failed` {section, name, error}
/// - `changed_meanwhile` {section, name}: edited here after the analysis, left alone
/// - `undo_edited_since` / `undo_later_sync` {section, name}: an undo left it alone
/// - `aws_profile_added` {profile, account, url}: SSO profile written to ~/.aws/config, needs login
/// - `aws_keys_added` {profile, account}: access-key profile + keys written to ~/.aws, ready
/// - `aws_profile_conflict` {profile, section}: a same-named section differs, left unchanged
/// - `aws_profile_failed` {profile, error}
/// - `azure_login_needed` / `cloudflare_login_needed` / `claude_login_needed` {account, id}: new
///   account, logged out here
/// - `other` {message}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncWarning {
    pub code: String,
    pub params: BTreeMap<String, String>,
}

impl SyncWarning {
    pub(crate) fn new(code: &str, params: &[(&str, &str)]) -> Self {
        Self {
            code: code.to_string(),
            params: params
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    pub(crate) fn other(message: impl Into<String>) -> Self {
        Self::new("other", &[("message", &message.into())])
    }
}

/// Plaintext of a sealed bundle. No `Debug`: it holds secrets.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SyncPayload {
    pub(crate) format: String,
    pub(crate) version: u32,
    /// The categories the source put in. A category it left out is never applied, and no
    /// deletion is inferred from it.
    pub(crate) categories: SyncCategories,
    pub(crate) bundle: Bundle,
    #[serde(default)]
    pub(crate) secrets: SecretPayload,
    /// Built-in MCP servers switched off per project, keyed by the source's project NAME.
    #[serde(default)]
    pub(crate) builtin_mcp_disabled: BTreeMap<String, Vec<String>>,
    /// The portable setting keys the source knows (sent with the settings): one of them missing from
    /// `bundle.settings` is at its default there, and taking that resets it here. `None` (an older
    /// source): nothing is inferred from a missing key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) settings_keys: Option<Vec<String>>,
    /// The source read its secrets (Keychain) for this bundle: an item without a secret then has
    /// none there (an MCP server's values / a VPS passphrase removed), and taking it removes it here.
    /// False for an older source: a missing secret is never taken as a removal.
    #[serde(default)]
    pub(crate) secrets_included: bool,
}

// ---- Build -------------------------------------------------------------------

/// Gather the ticked categories, compress and seal them with `key` (XChaCha20-Poly1305, random
/// nonce, AAD `devdy-device-sync:v1`).
pub async fn build_sync_bundle(
    app: &AppHandle,
    db: &Db,
    cats: &SyncCategories,
    key: &[u8; 32],
) -> Result<Vec<u8>, String> {
    let sections = backup::Sections {
        carry_user_ssh_keys: !cats.skip_personal_ssh_keys,
        ..sections_of(cats)
    };
    let (mut bundle, secrets) = backup::collect_sections(app, db, true, sections).await?;
    // `home_dir` stays: a project created on the puller moves under its home (the bundle is
    // sealed end to end, only the user's own devices open it).
    // Source project ids + repo keys, for the puller's project matcher.
    crate::device_sync::project_match::enrich_bundle(db, &mut bundle).await?;
    let builtin_mcp_disabled = if cats.projects {
        collect_builtin_disabled(db).await?
    } else {
        BTreeMap::new()
    };
    let payload = SyncPayload {
        format: FORMAT.to_string(),
        version: VERSION,
        categories: cats.clone(),
        bundle,
        secrets,
        builtin_mcp_disabled,
        settings_keys: cats.settings.then(sync_setting_keys),
        // Only when the Keychain store was actually read: an unreadable one yields no secrets,
        // and the puller must not take that as "removed there".
        secrets_included: crate::secrets::store_readable(),
    };
    let key = *key;
    tokio::task::spawn_blocking(move || seal_payload(&payload, &key))
        .await
        .map_err(|e| e.to_string())?
}

/// Every setting key a device sync carries ([`is_sync_setting`]).
///
/// [`is_sync_setting`]: crate::commands::settings::is_sync_setting
pub(crate) fn sync_setting_keys() -> Vec<String> {
    crate::commands::settings::PORTABLE_SETTING_KEYS
        .iter()
        .filter(|k| crate::commands::settings::is_sync_setting(k))
        .map(|k| k.to_string())
        .collect()
}

pub(crate) async fn collect_builtin_disabled(
    db: &Db,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.name, d.name FROM project_builtin_mcp_disabled d \
         JOIN projects p ON p.id = d.project_id ORDER BY p.name, d.name",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (project, name) in rows {
        out.entry(project).or_default().push(name);
    }
    Ok(out)
}

fn seal_payload(payload: &SyncPayload, key: &[u8; 32]) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    // The puller would refuse it; say so instead of shipping it.
    if json.len() as u64 > MAX_PLAIN_LEN {
        return Err(ERR_TOO_LARGE.to_string());
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&json).map_err(|e| e.to_string())?;
    drop(json);
    let plain = z.finish().map_err(|e| e.to_string())?;

    let mut nonce: Nonce = [0u8; NONCE_LEN];
    copy_randombytes(&mut nonce);
    let header = MAGIC.len() + NONCE_LEN;
    let mut out = vec![0u8; header + plain.len() + TAG_LEN];
    out[..MAGIC.len()].copy_from_slice(MAGIC);
    out[MAGIC.len()..header].copy_from_slice(&nonce);
    crypto_aead_xchacha20poly1305_ietf_encrypt(&mut out[header..], &plain, Some(AAD), &nonce, key)
        .map_err(|_| "Could not encrypt the sync data".to_string())?;
    Ok(out)
}

/// Open a sealed bundle. Errors are stable codes the UI translates; a wrong key reads as
/// corrupted data, since the transport already proved the password. Each stage's input is freed
/// as soon as the next one is decoded, so at most two copies of the data are alive at once.
fn open_payload(bytes: Vec<u8>, key: &[u8; 32]) -> Result<SyncPayload, String> {
    let corrupt = || ERR_BUNDLE_CORRUPT.to_string();
    let header = MAGIC.len() + NONCE_LEN;
    if bytes.len() < header + TAG_LEN {
        return Err(corrupt());
    }
    if &bytes[..MAGIC.len()] != MAGIC {
        // Another sync format version ("DDS2"…) rather than garbage.
        return Err(if bytes.starts_with(&MAGIC[..3]) {
            ERR_BUNDLE_VERSION.to_string()
        } else {
            corrupt()
        });
    }
    let nonce: Nonce = bytes[MAGIC.len()..header]
        .try_into()
        .map_err(|_| corrupt())?;
    let cipher = &bytes[header..];
    let mut plain = vec![0u8; cipher.len() - TAG_LEN];
    crypto_aead_xchacha20poly1305_ietf_decrypt(&mut plain, cipher, Some(AAD), &nonce, key)
        .map_err(|_| corrupt())?;
    drop(bytes);
    let mut json = Vec::new();
    flate2::read::ZlibDecoder::new(plain.as_slice())
        .take(MAX_PLAIN_LEN + 1)
        .read_to_end(&mut json)
        .map_err(|_| corrupt())?;
    drop(plain);
    if json.len() as u64 > MAX_PLAIN_LEN {
        return Err(ERR_TOO_LARGE.to_string());
    }
    let payload: SyncPayload = serde_json::from_slice(&json).map_err(|_| corrupt())?;
    if payload.format != FORMAT {
        return Err(corrupt());
    }
    if payload.version > VERSION {
        return Err(ERR_BUNDLE_VERSION.to_string());
    }
    Ok(payload)
}

// ---- Open --------------------------------------------------------------------

/// Decrypt and decode a pulled bundle. A wrong key fails before anything is looked at.
pub(crate) async fn open_sync_bundle(
    bytes: Vec<u8>,
    key: &[u8; 32],
) -> Result<SyncPayload, String> {
    let key = *key;
    tokio::task::spawn_blocking(move || open_payload(bytes, &key))
        .await
        .map_err(|_| ERR_BUNDLE_CORRUPT.to_string())?
}

/// Local projects linked to any of the skills / rules `names`.
pub(crate) async fn projects_using(db: &Db, names: &BTreeSet<&str>) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT ps.project_id, s.name FROM project_skills ps JOIN skills s ON s.id = ps.skill_id \
         UNION SELECT pr.project_id, r.name FROM project_rules pr JOIN rules r ON r.id = pr.rule_id",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .filter(|(_, name)| names.contains(name.as_str()))
        .map(|(id, _)| id)
        .collect()
}

/// One `project_folder_missing` per project in `ids` whose folder isn't on this machine: its
/// settings and links are saved, but no skill / rule could be written there.
pub(crate) async fn missing_folders(db: &Db, ids: &BTreeSet<String>) -> Vec<SyncWarning> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for id in ids {
        if let Ok(Some(row)) =
            sqlx::query_as::<_, (String, String)>("SELECT name, path FROM projects WHERE id = ?")
                .bind(id)
                .fetch_optional(db)
                .await
        {
            rows.push(row);
        }
    }
    rows.sort();
    rows.into_iter()
        .filter(|(_, path)| !std::path::Path::new(path).is_dir())
        .map(|(project, path)| {
            SyncWarning::new(
                "project_folder_missing",
                &[("project", &project), ("path", &path)],
            )
        })
        .collect()
}

/// Apply a source project to the local project the matcher resolved (`entry.local_id`; an undo
/// restoring a previous LOCAL copy, `restore`, finds it by its exact name): exactly its name,
/// settings, repos (matched by repo key; a local repo keeps its path), links and built-in MCP
/// switches. A project the matcher found nowhere here (`entry.create`) — or one an undo brings
/// back — is created at the source's path moved under this machine's home; its folder is never
/// created (links are settings, written to disk once the folder is there). `None` when there is
/// no such project and nothing to create. Returns the outcome (`Created` for a new project), the
/// local id and the links that could not be switched on.
pub(crate) async fn sync_project(
    db: &Db,
    entry: &ProjectEntry,
    builtin_disabled: &[String],
    restore: bool,
) -> Result<Option<(Upsert, String, Vec<LinkWarning>)>, String> {
    let found = match (&entry.local_id, restore) {
        (Some(id), _) => backup::id_by(db, "projects", "id", id).await?,
        (None, true) => backup::id_by(db, "projects", "name", &entry.name).await?,
        (None, false) => None,
    };
    let (id, created) = match found {
        Some(id) => (id, false),
        None if entry.create || restore => (
            backup::insert_project_row(db, entry, &entry.path).await?,
            true,
        ),
        None => return Ok(None),
    };
    let mut warnings = Vec::new();
    let mut changed = backup::update_project_row(db, &id, entry, ProjectApply::Exact).await?;
    changed |= backup::apply_project_repos(db, &id, entry, ProjectApply::Exact).await?;
    changed |=
        backup::apply_project_links(db, &id, entry, ProjectApply::Exact, &mut warnings).await?;
    for name in mcp::BUILTIN_MCP_NAMES {
        let want_off = builtin_disabled.iter().any(|d| d == name);
        let is_off = sqlx::query_scalar::<_, i64>(
            "SELECT 1 FROM project_builtin_mcp_disabled WHERE project_id = ? AND name = ?",
        )
        .bind(&id)
        .bind(name)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .is_some();
        if want_off != is_off {
            mcp::set_project_builtin_mcp(db, &id, name, !want_off).await?;
            changed = true;
        }
    }
    let outcome = match (created, changed) {
        (true, _) => Upsert::Created,
        (false, true) => Upsert::Updated,
        (false, false) => Upsert::Unchanged,
    };
    Ok(Some((outcome, id, warnings)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn payload(categories: SyncCategories, sections: serde_json::Value) -> SyncPayload {
        let mut bundle =
            json!({ "format": "devdy-settings-backup", "version": 1, "exported_at": "" });
        for (k, v) in sections.as_object().unwrap() {
            bundle[k] = v.clone();
        }
        SyncPayload {
            format: FORMAT.into(),
            version: VERSION,
            categories,
            bundle: serde_json::from_value(bundle).unwrap(),
            ..Default::default()
        }
    }

    fn todo(id: &str, text: &str, project: Option<&str>) -> serde_json::Value {
        json!({
            "id": id, "text": text, "done": false, "position": 0, "created_at": "c",
            "due_date": "2026-11-05",
            "project": project.map(|p| json!({ "name": p, "path": format!("/source/{p}") })),
            "focus": { "due_time": "09:30", "priority": 1, "status": "todo" },
        })
    }

    #[test]
    fn sealed_bundle_round_trips_and_rejects_a_wrong_key() {
        let cats = SyncCategories {
            todos: true,
            ..Default::default()
        };
        let p = payload(cats, json!({ "todos": [todo("t1", "buy milk", None)] }));
        let mut p = p;
        p.secrets
            .github
            .insert("gh".into(), "ghp_secret_token".into());
        let key = [7u8; 32];
        let sealed = seal_payload(&p, &key).unwrap();
        // Everything is encrypted, not just the secrets.
        let raw = String::from_utf8_lossy(&sealed);
        assert!(!raw.contains("buy milk") && !raw.contains("ghp_secret_token"));

        let opened = open_payload(sealed.clone(), &key).unwrap();
        assert_eq!(opened.bundle.todos[0].text, "buy milk");
        assert_eq!(
            opened.secrets.github.get("gh").map(String::as_str),
            Some("ghp_secret_token")
        );
        assert!(opened.categories.todos && !opened.categories.notes);

        let err = |b: &[u8], k: &[u8; 32]| open_payload(b.to_vec(), k).err().unwrap();
        assert_eq!(err(&sealed, &[8u8; 32]), ERR_BUNDLE_CORRUPT);
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert_eq!(err(&tampered, &key), ERR_BUNDLE_CORRUPT);
        assert_eq!(err(b"DDS1short", &key), ERR_BUNDLE_CORRUPT);
        let mut newer = sealed.clone();
        newer[3] = b'2';
        assert_eq!(err(&newer, &key), ERR_BUNDLE_VERSION);
        p.version = VERSION + 1;
        let from_newer = seal_payload(&p, &key).unwrap();
        p.version = VERSION;
        assert_eq!(err(&from_newer, &key), ERR_BUNDLE_VERSION);
        // An older puller's request (with `mirror`) still reads; ours no longer carries it.
        let old: SyncCategories =
            serde_json::from_value(json!({ "todos": true, "mirror": true })).unwrap();
        assert!(old.todos && !old.notes);
        let sent = serde_json::to_value(&old).unwrap();
        assert!(sent.get("mirror").is_none() && sent["todos"] == json!(true));
        // Two seals of the same data differ (random nonce).
        assert_ne!(seal_payload(&p, &key).unwrap(), sealed);
    }
}
