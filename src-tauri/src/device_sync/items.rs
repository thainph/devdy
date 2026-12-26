//! The items a device sync compares: one per `(kind, key)` with the match keys the apply uses
//! (todos / notes / secret notes by id, Slack threads by channel + ts, skills / rules / groups /
//! MCP by name, VPS / accounts by label, settings by key, projects by name). Each carries the
//! bundle entry its writer takes, its secret part (never shown), the canonical projection of the
//! synced fields and the hash of that projection (an HMAC when the item holds a secret).

use crate::commands::settings::is_sync_setting;
use crate::commands::settings_backup::{Bundle, SecretPayload};
use crate::device_sync::bundle::SyncCategories;
use crate::device_sync::versioning::{content_hash, secret_hash};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// The categories the dialog ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Category {
    Todos,
    Notes,
    SecretNotes,
    SlackThreads,
    SkillsRules,
    Projects,
    Settings,
    McpServers,
    VpsServers,
    Accounts,
}

impl Category {
    pub const ALL: [Category; 10] = [
        Category::Todos,
        Category::Notes,
        Category::SecretNotes,
        Category::SlackThreads,
        Category::SkillsRules,
        Category::Projects,
        Category::Settings,
        Category::McpServers,
        Category::VpsServers,
        Category::Accounts,
    ];

    /// The UI key (`deviceSync.sections.<key>`).
    pub fn key(self) -> &'static str {
        match self {
            Category::Todos => "todos",
            Category::Notes => "notes",
            Category::SecretNotes => "secretNotes",
            Category::SlackThreads => "slackThreads",
            Category::SkillsRules => "skillsRules",
            Category::Projects => "projects",
            Category::Settings => "settings",
            Category::McpServers => "mcpServers",
            Category::VpsServers => "vpsServers",
            Category::Accounts => "accounts",
        }
    }

    pub fn on(self, c: &SyncCategories) -> bool {
        match self {
            Category::Todos => c.todos,
            Category::Notes => c.notes,
            Category::SecretNotes => c.secret_notes,
            Category::SlackThreads => c.slack_threads,
            Category::SkillsRules => c.skills_rules,
            Category::Projects => c.projects,
            Category::Settings => c.settings,
            Category::McpServers => c.mcp_servers,
            Category::VpsServers => c.vps_servers,
            Category::Accounts => c.accounts,
        }
    }
}

/// One item kind. `deletes`: a source deletion propagates here (false for projects, settings,
/// Slack threads and the Google OAuth client, which a sync never deletes).
#[derive(Debug)]
pub(crate) struct KindInfo {
    pub kind: &'static str,
    pub category: Category,
    pub deletes: bool,
}

/// Every kind, in write order (projects before notes / todos / threads; libraries before the
/// groups and projects that link to them; accounts before projects).
pub(crate) const KINDS: &[KindInfo] = &[
    KindInfo {
        kind: "settings",
        category: Category::Settings,
        deletes: false,
    },
    KindInfo {
        kind: "skills",
        category: Category::SkillsRules,
        deletes: true,
    },
    KindInfo {
        kind: "rules",
        category: Category::SkillsRules,
        deletes: true,
    },
    KindInfo {
        kind: "skillGroups",
        category: Category::SkillsRules,
        deletes: true,
    },
    KindInfo {
        kind: "ruleGroups",
        category: Category::SkillsRules,
        deletes: true,
    },
    KindInfo {
        kind: "mcpServers",
        category: Category::McpServers,
        deletes: true,
    },
    KindInfo {
        kind: "vpsServers",
        category: Category::VpsServers,
        deletes: true,
    },
    KindInfo {
        kind: "githubAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "gitlabAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "awsAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "azureAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "cloudflareAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "googleClient",
        category: Category::Accounts,
        deletes: false,
    },
    KindInfo {
        kind: "googleAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "claudeAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "codexAccounts",
        category: Category::Accounts,
        deletes: true,
    },
    KindInfo {
        kind: "secretNotes",
        category: Category::SecretNotes,
        deletes: true,
    },
    KindInfo {
        kind: "projects",
        category: Category::Projects,
        deletes: false,
    },
    KindInfo {
        kind: "notes",
        category: Category::Notes,
        deletes: true,
    },
    KindInfo {
        kind: "todos",
        category: Category::Todos,
        deletes: true,
    },
    KindInfo {
        kind: "slackAccounts",
        category: Category::SlackThreads,
        deletes: true,
    },
    KindInfo {
        kind: "slackThreads",
        category: Category::SlackThreads,
        deletes: false,
    },
    KindInfo {
        kind: "slackCustomers",
        category: Category::SlackThreads,
        deletes: true,
    },
];

pub(crate) fn kind_info(kind: &str) -> Option<&'static KindInfo> {
    KINDS.iter().find(|k| k.kind == kind)
}

/// Position of `kind` in [`KINDS`] (write order); unknown kinds last.
pub(crate) fn kind_order(kind: &str) -> usize {
    KINDS
        .iter()
        .position(|k| k.kind == kind)
        .unwrap_or(KINDS.len())
}

/// Deletion order: dependents (todos, notes, groups) before what they point at.
pub(crate) fn delete_order(kind: &str) -> usize {
    const ORDER: [&str; 17] = [
        "todos",
        "notes",
        "secretNotes",
        "slackCustomers",
        "skillGroups",
        "ruleGroups",
        "skills",
        "rules",
        "mcpServers",
        "vpsServers",
        "githubAccounts",
        "gitlabAccounts",
        "awsAccounts",
        "azureAccounts",
        "cloudflareAccounts",
        "googleAccounts",
        "slackAccounts",
    ];
    ORDER.iter().position(|k| *k == kind).unwrap_or(ORDER.len())
}

/// One side's copy of an item. No `Debug`: it holds secrets.
#[derive(Clone)]
pub(crate) struct Item {
    pub kind: &'static str,
    pub key: String,
    pub label: String,
    pub updated_at: Option<String>,
    /// The bundle entry (what the writers take).
    pub entry: Value,
    /// The secret part (token, MCP values, passphrase / key, sealed note). Never shown.
    pub secret: Option<Value>,
    /// The synced fields, canonicalised; no secret in it.
    pub proj: Value,
    pub hash: String,
    /// HMAC of the secret part alone, to tell "the secret differs" without showing it.
    pub secret_tag: Option<String>,
    /// Fingerprint of everything the item holds here (whole entry + secret), synced or not, e.g. a
    /// Slack thread's messages fetched later: an undo only removes or overwrites an item that still
    /// has the fingerprint the sync left.
    pub full: String,
}

impl Item {
    #[allow(clippy::too_many_arguments)]
    fn new(
        kind: &'static str,
        key: String,
        label: String,
        updated_at: Option<String>,
        entry: Value,
        proj: Value,
        secret: Option<Value>,
        hmac: &[u8; 32],
    ) -> Self {
        let secret = secret.filter(|s| !s.is_null());
        let (hash, secret_tag) = match &secret {
            Some(s) => (
                secret_hash(hmac, &json!({ "e": proj, "s": s })),
                Some(secret_hash(hmac, s)),
            ),
            None => (content_hash(&proj), None),
        };
        let full = full_fingerprint(&entry, secret.as_ref(), hmac);
        Self {
            kind,
            key,
            label,
            updated_at,
            entry,
            secret,
            proj,
            hash,
            secret_tag,
            full,
        }
    }
}

/// A portable setting the source explicitly does not have (at its default there): taking it
/// removes the local row, so the setting falls back to its default here too.
pub(crate) fn unset_setting(key: &str, hmac: &[u8; 32]) -> Item {
    Item::new(
        "settings",
        key.to_string(),
        key.to_string(),
        None,
        Value::Null,
        Value::Null,
        None,
        hmac,
    )
}

/// An "unset" setting ([`unset_setting`]).
pub(crate) fn is_unset(item: &Item) -> bool {
    item.kind == "settings" && item.entry.is_null()
}

/// Kinds a rename on the source is applied to as a rename here (the local row keeps its id, so its
/// Keychain secrets, project links and sessions stay): keyed by a label / name the user can change,
/// stored in SQLite only.
pub(crate) const RENAME_KINDS: [&str; 10] = [
    "githubAccounts",
    "gitlabAccounts",
    "awsAccounts",
    "azureAccounts",
    "cloudflareAccounts",
    "googleAccounts",
    "claudeAccounts",
    "codexAccounts",
    "mcpServers",
    "vpsServers",
];

/// The source's row id of an item (its bundle entry's `id`), remembered in the base to tell a
/// rename from a delete + create.
pub(crate) fn source_id(item: &Item) -> Option<String> {
    item.entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// [`Item::full`] of an entry with its secret part as hashed (a VPS server: `{passphrase, key_data}`).
fn full_fingerprint(entry: &Value, secret: Option<&Value>, hmac: &[u8; 32]) -> String {
    match secret {
        Some(s) => secret_hash(hmac, &json!({ "e": entry, "s": s })),
        None => content_hash(entry),
    }
}

/// The [`Item::full`] fingerprint `item` would have with `secret` (its stored form) instead of
/// its own: what a compare-and-swap wrote, whatever was read back afterwards.
pub(crate) fn full_with_secret(item: &Item, secret: Option<&Value>, hmac: &[u8; 32]) -> String {
    let hashed = match (item.kind, secret) {
        ("vpsServers", Some(s)) => {
            Some(json!({ "passphrase": s.get("passphrase"), "key_data": s.get("key_data") }))
                .filter(|c| !c["passphrase"].is_null() || !c["key_data"].is_null())
        }
        (_, s) => s.cloned(),
    };
    full_fingerprint(&item.entry, hashed.as_ref(), hmac)
}

fn to_value<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// `v` without `keys` (top level).
fn strip(v: &Value, keys: &[&str]) -> Value {
    let mut v = v.clone();
    if let Some(map) = v.as_object_mut() {
        for k in keys {
            map.remove(*k);
        }
    }
    v
}

/// Only `keys` of `v` (missing ones as null).
fn pick(v: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for k in keys {
        out.insert((*k).to_string(), v.get(*k).cloned().unwrap_or(Value::Null));
    }
    Value::Object(out)
}

/// A project reference compares by NAME: paths, ids and repo keys differ between machines, and
/// on the pulling side the matcher already put the local project's name in a matched source
/// reference (`device_sync::project_match`), so the same project compares equal.
fn project_by_name(v: &mut Value) {
    if let Some(map) = v.as_object_mut() {
        let name = map
            .get("project")
            .and_then(|p| p.get("name"))
            .cloned()
            .unwrap_or(Value::Null);
        map.insert("project".to_string(), name);
    }
}

/// Mark the default account in a projection. Only when set, so every other account keeps the
/// hash it had before defaults were compared.
fn with_default(proj: &mut Value, is_default: bool) {
    if let (true, Some(map)) = (is_default, proj.as_object_mut()) {
        map.insert("is_default".to_string(), Value::Bool(true));
    }
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

/// Key of a Slack thread: channel + thread ts, else its id.
pub(crate) fn slack_key(entry: &Value) -> String {
    match (
        str_field(entry, "channel_id"),
        str_field(entry, "thread_ts"),
    ) {
        (Some(c), Some(ts)) => format!("{c}/{ts}"),
        _ => format!("id:{}", str_field(entry, "id").unwrap_or_default()),
    }
}

/// The items of `cats` in a bundle (the source's, or this machine's own snapshot).
pub(crate) fn extract_items(
    bundle: &Bundle,
    secrets: &SecretPayload,
    builtin_disabled: &BTreeMap<String, Vec<String>>,
    cats: &SyncCategories,
    hmac: &[u8; 32],
) -> Vec<Item> {
    let mut out = Vec::new();
    let mut push = |kind: &'static str,
                    key: String,
                    label: String,
                    updated_at: Option<String>,
                    entry: Value,
                    proj: Value,
                    secret: Option<Value>| {
        out.push(Item::new(
            kind, key, label, updated_at, entry, proj, secret, hmac,
        ));
    };

    if cats.settings {
        for (k, v) in bundle.settings.iter().filter(|(k, _)| is_sync_setting(k)) {
            push(
                "settings",
                k.clone(),
                k.clone(),
                None,
                json!(v),
                json!(v),
                None,
            );
        }
    }

    if cats.skills_rules {
        for e in &bundle.skills {
            let entry = to_value(e);
            push(
                "skills",
                e.name.clone(),
                e.name.clone(),
                None,
                entry.clone(),
                strip(&entry, &["id"]),
                None,
            );
        }
        for e in &bundle.rules {
            let entry = to_value(e);
            push(
                "rules",
                e.name.clone(),
                e.name.clone(),
                None,
                entry.clone(),
                strip(&entry, &["id"]),
                None,
            );
        }
        for (kind, groups) in [
            ("skillGroups", &bundle.skill_groups),
            ("ruleGroups", &bundle.rule_groups),
        ] {
            for e in groups {
                let entry = to_value(e);
                push(
                    kind,
                    e.name.clone(),
                    e.name.clone(),
                    None,
                    entry.clone(),
                    entry,
                    None,
                );
            }
        }
    }

    if cats.mcp_servers {
        for e in &bundle.mcp_servers {
            // `lazy_auto` is derived here from the command. The Start mode travels (`null` =
            // automatic; absent = an older source, whose import keeps this machine's) but is
            // fingerprinted only when forced, so items hash as they did before it existed.
            let entry = strip(&to_value(e), &["lazy_auto"]);
            let secret = secrets.mcp.get(&e.id).map(to_value);
            let mut drop = vec!["id", "created_at"];
            if entry.get("lazy").is_some_and(Value::is_null) {
                drop.push("lazy");
            }
            let proj = strip(&entry, &drop);
            push(
                "mcpServers",
                e.name.clone(),
                e.name.clone(),
                None,
                entry,
                proj,
                secret,
            );
        }
    }

    if cats.vps_servers {
        for e in &bundle.vps_servers {
            let entry = to_value(e);
            // The managed key's file name is cosmetic: compare passphrase + key bytes.
            let secret = secrets
                .servers
                .get(&e.id)
                .map(|s| json!({ "passphrase": s.passphrase, "key_data": s.key_data }))
                .filter(|s| !s["passphrase"].is_null() || !s["key_data"].is_null());
            let full_secret = secrets.servers.get(&e.id).map(to_value);
            let proj = strip(&entry, &["id"]);
            let mut item = Item::new(
                "vpsServers",
                e.label.clone(),
                e.label.clone(),
                None,
                entry,
                proj,
                secret,
                hmac,
            );
            // The writer needs the file name too.
            item.secret = full_secret.filter(|_| item.secret.is_some());
            out.push(item);
        }
    }

    if cats.accounts {
        for e in &bundle.github_accounts {
            let entry = to_value(e);
            let proj = pick(&entry, &["username", "scopes", "boards"]);
            let secret = secrets.github.get(&e.id).map(|t| json!(t));
            out.push(Item::new(
                "githubAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                entry,
                proj,
                secret,
                hmac,
            ));
        }
        for e in &bundle.gitlab_accounts {
            let entry = to_value(e);
            let proj = pick(&entry, &["username", "host", "email", "scopes"]);
            let secret = secrets.gitlab.get(&e.id).map(|t| json!(t));
            out.push(Item::new(
                "gitlabAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                entry,
                proj,
                secret,
                hmac,
            ));
        }
        for e in &bundle.aws_accounts {
            let entry = to_value(e);
            let proj = pick(
                &entry,
                &[
                    "auth_method",
                    "region",
                    "profile_name",
                    "tags",
                    "profile_config",
                ],
            );
            // The profile's own keys as older versions sent them, plus its chain's under `sources`.
            let own = secrets.aws_keys.get(&e.id).map(to_value);
            let secret = match secrets.aws_source_keys.get(&e.id).filter(|m| !m.is_empty()) {
                None => own,
                Some(sources) => {
                    let mut v = own.unwrap_or_else(|| json!({}));
                    v["sources"] = to_value(sources);
                    Some(v)
                }
            };
            out.push(Item::new(
                "awsAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                entry,
                proj,
                secret,
                hmac,
            ));
        }
        for e in &bundle.azure_accounts {
            let entry = to_value(e);
            // The writer only updates these on an existing account.
            let proj = pick(&entry, &["tenant", "tags"]);
            out.push(Item::new(
                "azureAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                entry,
                proj,
                None,
                hmac,
            ));
        }
        for e in &bundle.cloudflare_accounts {
            let entry = to_value(e);
            // Metadata only: the wrangler session (refresh token) stays in this machine's
            // account dir. The writer only updates these on an existing account.
            let proj = pick(&entry, &["tags"]);
            out.push(Item::new(
                "cloudflareAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                entry,
                proj,
                None,
                hmac,
            ));
        }
        if let Some(client) = &secrets.google_client {
            let label = "Google OAuth client".to_string();
            let secret =
                json!({ "client_id": client.client_id, "client_secret": client.client_secret });
            out.push(Item::new(
                "googleClient",
                "client".into(),
                label,
                None,
                json!({}),
                json!({}),
                Some(secret),
                hmac,
            ));
        }
        for e in &bundle.google_accounts {
            let entry = to_value(e);
            let mut proj = pick(&entry, &["email", "scope"]);
            with_default(&mut proj, e.is_default);
            let secret = secrets.google_accounts.get(&e.id).map(|t| json!(t));
            out.push(Item::new(
                "googleAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                entry,
                proj,
                secret,
                hmac,
            ));
        }
        for e in &bundle.claude_accounts {
            // Metadata only, the label is the whole identity, plus which one is the default. The
            // provider / auth method are this machine's own detection (fill-only), not compared.
            let mut proj = json!({});
            with_default(&mut proj, e.is_default);
            out.push(Item::new(
                "claudeAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                to_value(e),
                proj,
                None,
                hmac,
            ));
        }
        for e in &bundle.codex_accounts {
            // Label (+ default) only — no codex_home, no auth.json.
            let mut proj = json!({});
            with_default(&mut proj, e.is_default);
            out.push(Item::new(
                "codexAccounts",
                e.label.clone(),
                e.label.clone(),
                None,
                to_value(e),
                proj,
                None,
                hmac,
            ));
        }
    }

    if cats.secret_notes {
        if let Some(vault) = &secrets.secret_vault {
            for (id, note) in &vault.notes {
                let entry = to_value(note);
                // Sealed: the whole note is secret; only its dates are shown.
                let proj = json!({ "position": note.position });
                out.push(Item::new(
                    "secretNotes",
                    id.clone(),
                    String::new(),
                    Some(note.updated_at.clone()),
                    entry.clone(),
                    proj,
                    Some(entry),
                    hmac,
                ));
            }
        }
    }

    if cats.projects {
        for e in &bundle.projects {
            let mut entry = to_value(e);
            // Keyed by the source's name (the matcher may have put the local one in `name`).
            let source_name = e.orig_name.as_ref().unwrap_or(&e.name);
            let mut disabled = builtin_disabled
                .get(source_name)
                .cloned()
                .unwrap_or_default();
            disabled.sort();
            entry["builtin_mcp_disabled"] = json!(disabled);
            // The name the local project takes (a rename there is synced).
            if let Some(name) = &e.sync_name {
                entry["name"] = json!(name);
            }
            // Path, id and order stay per machine; the match keys are the matcher's, not synced
            // fields. Repos compare by identity (repo key, else name), never by path; none at all
            // stays out so the hash of a repo-less project is what older builds recorded.
            let mut proj = strip(
                &entry,
                &[
                    "id",
                    "path",
                    "created_at",
                    "position",
                    "repos",
                    "github_reviewer_account",
                    "repo_keys",
                    "local_id",
                    "complete",
                    "create",
                ],
            );
            let mut repos: Vec<Value> = e
                .repos
                .iter()
                .map(|r| json!({ "key": crate::commands::settings_backup::repo_identity(r), "name": r.name }))
                .collect();
            repos.sort_by_key(|r| crate::device_sync::versioning::canonical_json(r));
            if !repos.is_empty() {
                proj["repos"] = json!(repos);
            }
            // A source project matched to no local one (and not created here) never pairs with a
            // same-named local project (`?` can't start the key of a local one: it is its name).
            let key = if e.unmatched && !e.create {
                format!("?{}", e.name)
            } else {
                e.name.clone()
            };
            out.push(Item::new(
                "projects",
                key,
                e.name.clone(),
                None,
                entry,
                proj,
                None,
                hmac,
            ));
        }
    }

    if cats.notes {
        for e in &bundle.notes {
            let entry = to_value(e);
            let mut proj = strip(&entry, &["id", "created_at", "updated_at"]);
            project_by_name(&mut proj);
            let updated = Some(e.updated_at.clone()).filter(|u| !u.is_empty());
            out.push(Item::new(
                "notes",
                e.id.clone(),
                e.title.clone(),
                updated,
                entry,
                proj,
                None,
                hmac,
            ));
        }
    }

    if cats.todos {
        for e in &bundle.todos {
            let entry = to_value(e);
            let mut proj = strip(&entry, &["id", "created_at"]);
            project_by_name(&mut proj);
            let mut focus = proj.get("focus").cloned().unwrap_or_else(|| json!({}));
            if let Some(f) = focus.as_object_mut() {
                f.remove("updated_at");
            }
            proj["focus"] = focus;
            let updated = e
                .focus
                .get("updated_at")
                .and_then(Value::as_str)
                .map(str::to_string);
            out.push(Item::new(
                "todos",
                e.id.clone(),
                e.text.clone(),
                updated,
                entry,
                proj,
                None,
                hmac,
            ));
        }
    }

    if cats.slack_threads {
        for e in &bundle.slack_accounts {
            let entry = to_value(e);
            let key = e
                .team_id
                .as_deref()
                .map(str::to_string)
                .unwrap_or_else(|| format!("id:{}", e.id));
            let proj = pick(&entry, &["team_name", "host", "user_name", "is_bot"]);
            let secret = secrets.slack.get(&e.id).map(|t| json!(t));
            out.push(Item::new(
                "slackAccounts",
                key,
                e.team_name.clone(),
                None,
                entry,
                proj,
                secret,
                hmac,
            ));
        }
        for e in &bundle.slack_threads {
            let entry = to_value(e);
            // What a sync changes on an existing thread: project, custom title. Messages stay the
            // local fetch's; translations only fill gaps.
            let mut proj = json!({
                "title_custom": e.title_custom,
                "title": if e.title_custom { json!(e.title) } else { Value::Null },
                "project": entry.get("project").cloned().unwrap_or(Value::Null),
            });
            project_by_name(&mut proj);
            let updated = Some(e.updated_at.clone()).filter(|u| !u.is_empty());
            out.push(Item::new(
                "slackThreads",
                slack_key(&entry),
                e.title.clone(),
                updated,
                entry,
                proj,
                None,
                hmac,
            ));
        }
        for e in &bundle.slack_customers {
            let entry = to_value(e);
            let key = format!("{}/{}", e.team_id, e.user_id);
            // The project compares by name: the matched one's local name (`project`), else the
            // name an older source sent.
            let mut proj = pick(&entry, &["note", "project_name"]);
            if let Some(p) = &e.project {
                proj["project_name"] = json!(p.name);
            }
            out.push(Item::new(
                "slackCustomers",
                key.clone(),
                key,
                None,
                entry,
                proj,
                None,
                hmac,
            ));
        }
    }
    out
}

/// What the conflict view shows of one side: the synced fields as text, never a secret.
pub(crate) fn view_fields(item: &Item) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    match item.kind {
        "secretNotes" => {
            for k in ["created_at", "updated_at"] {
                out.insert(k.to_string(), str_field(&item.entry, k).unwrap_or_default());
            }
            return out;
        }
        "skills" => {
            let files = item
                .proj
                .get("files")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut list = Vec::new();
            for f in &files {
                let path = str_field(f, "path").unwrap_or_default();
                let data = B64
                    .decode(str_field(f, "data").unwrap_or_default())
                    .unwrap_or_default();
                if path == "SKILL.md" {
                    out.insert(
                        "SKILL.md".into(),
                        String::from_utf8_lossy(&data).into_owned(),
                    );
                }
                list.push(format!("{path} ({} B)", data.len()));
            }
            out.insert("files".into(), list.join("\n"));
            for k in ["description", "target"] {
                out.insert(k.into(), text_of(item.proj.get(k).unwrap_or(&Value::Null)));
            }
            return out;
        }
        "settings" => {
            out.insert("value".into(), text_of(&item.proj));
            return out;
        }
        _ => {}
    }
    if let Some(map) = item.proj.as_object() {
        for (k, v) in map {
            match v {
                // One level of nesting (todo Focus fields) is flattened for a field-by-field view.
                Value::Object(inner) if k == "focus" => {
                    for (ik, iv) in inner {
                        out.insert(format!("{k}.{ik}"), text_of(iv));
                    }
                }
                _ => {
                    out.insert(k.clone(), text_of(v));
                }
            }
        }
    }
    out
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(items) if items.iter().all(Value::is_string) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        other => crate::device_sync::versioning::canonical_json(other),
    }
}

/// Field names whose text differs between the two views (a side missing counts as empty).
pub(crate) fn changed_fields(
    a: &BTreeMap<String, String>,
    b: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| {
            a.get(*k).map(String::as_str).unwrap_or("")
                != b.get(*k).map(String::as_str).unwrap_or("")
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(v: Value) -> Bundle {
        let mut b = json!({ "format": "devdy-settings-backup", "version": 1, "exported_at": "" });
        for (k, val) in v.as_object().unwrap() {
            b[k] = val.clone();
        }
        serde_json::from_value(b).unwrap()
    }

    fn all() -> SyncCategories {
        SyncCategories {
            todos: true,
            notes: true,
            secret_notes: true,
            slack_threads: true,
            skills_rules: true,
            projects: true,
            settings: true,
            mcp_servers: true,
            vps_servers: true,
            accounts: true,
            skip_personal_ssh_keys: false,
        }
    }

    fn items(b: &Bundle, s: &SecretPayload) -> Vec<Item> {
        extract_items(b, s, &BTreeMap::new(), &all(), &[3u8; 32])
    }

    #[test]
    fn hashes_skip_volatile_and_machine_fields() {
        let todo = |created: &str, updated: &str, path: &str| {
            json!({ "todos": [{
                "id": "t1", "text": "x", "done": false, "position": 1, "created_at": created,
                "project": { "name": "shop", "path": path },
                "focus": { "priority": 2, "status": "todo", "updated_at": updated },
            }]})
        };
        let s = SecretPayload::default();
        let a = items(&bundle(todo("c1", "u1", "/a/shop")), &s);
        let b = items(&bundle(todo("c2", "u2", "/b/shop")), &s);
        assert_eq!(a[0].hash, b[0].hash);
        assert_eq!(a[0].updated_at.as_deref(), Some("u1"));
        // A synced field does change it.
        let mut moved = todo("c1", "u1", "/a/shop");
        moved["todos"][0]["position"] = json!(2);
        assert_ne!(items(&bundle(moved), &s)[0].hash, a[0].hash);

        // Local ids don't matter where matching is by name.
        let rule = |id: &str| json!({ "rules": [{ "id": id, "name": "git", "description": "d", "target": "both", "content": "c" }] });
        assert_eq!(
            items(&bundle(rule("r1")), &s)[0].hash,
            items(&bundle(rule("r9")), &s)[0].hash
        );
        // Project: paths (its own and its repos') / id never compared; repos by identity.
        let project = |path: &str, repo: &str| {
            json!({ "projects": [{
                "id": path, "name": "shop", "path": path, "default_engine": "claude", "created_at": path,
                "repos": [{ "name": repo, "path": format!("{path}/{repo}"), "github_owner": "acme", "github_repo": "api", "created_at": "c" }],
            }]})
        };
        assert_eq!(
            items(&bundle(project("/a", "x")), &s)[0].hash,
            items(&bundle(project("/b", "x")), &s)[0].hash
        );
        assert_ne!(
            items(&bundle(project("/a", "x")), &s)[0].hash,
            items(&bundle(project("/a", "y")), &s)[0].hash
        );
        // A project without repos / new fields hashes as older builds recorded it.
        let bare = json!({ "projects": [{ "id": "1", "name": "shop", "path": "/a", "default_engine": "claude", "created_at": "c", "complete": true }] });
        let proj = &items(&bundle(bare), &s)[0].proj;
        for k in [
            "repos",
            "complete",
            "codex_account",
            "worktree_base_branch",
            "claude_connectors",
        ] {
            assert!(proj.get(k).is_none(), "{k}");
        }
    }

    #[test]
    fn machine_local_settings_are_not_items() {
        let b = bundle(
            json!({ "settings": { "theme": "dark", "terminal_app": "iTerm", "ui_scale": "1.2", "bogus": "x" } }),
        );
        let keys: Vec<String> = items(&b, &SecretPayload::default())
            .into_iter()
            .map(|i| i.key)
            .collect();
        assert_eq!(keys, vec!["theme".to_string()]);
    }

    #[test]
    fn secrets_are_hmac_hashed_and_never_in_views() {
        let b = bundle(
            json!({ "github_accounts": [{ "id": "g1", "label": "work", "username": "me" }] }),
        );
        let mut s = SecretPayload::default();
        s.github.insert("g1".into(), "ghp_SECRET".into());
        let with = items(&b, &s);
        let without = items(&b, &SecretPayload::default());
        assert!(with[0].hash.starts_with("h:"));
        assert!(!without[0].hash.starts_with("h:"));
        assert_ne!(with[0].hash, without[0].hash);
        let view = view_fields(&with[0]);
        assert!(!format!("{view:?}").contains("ghp_SECRET"));
        assert!(!with[0].hash.contains(&content_hash(&json!("ghp_SECRET"))));
        // Another token, same metadata: same view, different hash and tag.
        s.github.insert("g1".into(), "ghp_OTHER".into());
        let other = items(&b, &s);
        assert_ne!(other[0].hash, with[0].hash);
        assert_ne!(other[0].secret_tag, with[0].secret_tag);
        assert!(changed_fields(&view, &view_fields(&other[0])).is_empty());
    }

    #[test]
    fn unticked_categories_give_no_items_and_keys_follow_the_match_rules() {
        let b = bundle(json!({
            "notes": [{ "id": "n1", "title": "T", "content": "c", "position": 0, "created_at": "c", "updated_at": "u" }],
            "slack_threads": [
                { "id": "s1", "title": "S", "position": 0, "created_at": "c", "updated_at": "u", "channel_id": "C1", "thread_ts": "1.0" },
                { "id": "s2", "title": "L", "position": 1, "created_at": "c", "updated_at": "u" },
            ],
        }));
        let only_notes = SyncCategories {
            notes: true,
            ..Default::default()
        };
        let got = extract_items(
            &b,
            &SecretPayload::default(),
            &BTreeMap::new(),
            &only_notes,
            &[0u8; 32],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].kind, got[0].key.as_str(), got[0].label.as_str()),
            ("notes", "n1", "T")
        );
        let keys: Vec<String> = items(&b, &SecretPayload::default())
            .into_iter()
            .filter(|i| i.kind == "slackThreads")
            .map(|i| i.key)
            .collect();
        assert_eq!(keys, vec!["C1/1.0".to_string(), "id:s2".to_string()]);
    }

    #[test]
    fn views_show_text_fields_and_what_changed() {
        let note = |content: &str| json!({ "notes": [{ "id": "n1", "title": "T", "content": content, "position": 0, "created_at": "c", "updated_at": "u" }] });
        let s = SecretPayload::default();
        let a = view_fields(&items(&bundle(note("one\ntwo")), &s)[0]);
        let b = view_fields(&items(&bundle(note("one\nthree")), &s)[0]);
        assert_eq!(a.get("content").map(String::as_str), Some("one\ntwo"));
        assert_eq!(changed_fields(&a, &b), vec!["content".to_string()]);
        let skill = json!({ "skills": [{ "id": "s", "name": "x", "description": "d", "target": "both",
            "files": [{ "path": "SKILL.md", "data": B64.encode("hello") }] }] });
        let v = view_fields(&items(&bundle(skill), &s)[0]);
        assert_eq!(v.get("SKILL.md").map(String::as_str), Some("hello"));
        assert_eq!(v.get("files").map(String::as_str), Some("SKILL.md (5 B)"));
    }
}
