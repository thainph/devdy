//! Which local project a source device's project is (device sync).
//!
//! Paths and ids differ between machines and names drift, so a project is matched in layers:
//!
//! 1. **Remembered mapping** (`device_sync_project_map`): `(source device id, source project id)`
//!    → local project (or "skip"), saved whenever a sync applies a match, automatic or chosen.
//!    It survives renames and repo changes on either side.
//! 2. **Repo overlap**: normalized repo keys (`github:owner/repo`, `gitlab:host:group/project`,
//!    `gitlab-id:host:id`). Exactly one local project sharing a key matches; two or more is
//!    ambiguous and asked.
//! 3. **Name** (trimmed, case-insensitive), only when it doesn't contradict repo info: when BOTH
//!    sides have repo keys and none overlap, a same-named project is asked (`nameConflict`), never
//!    matched silently. A side without any repo key can't contradict, so the name decides.
//!
//! Two source projects landing on the same local project are both asked (`duplicate`), unless
//! exactly one of them got there through a remembered mapping.
//!
//! The pure part ([`match_project`], [`match_all`]) has no I/O; [`resolve_payload`] rewrites a
//! pulled payload so every matched project reference carries the local project (`local_id`) and
//! its LOCAL name: the hashes then compare like for like, and a bundle whose names already agree
//! hashes exactly as before this matcher existed.

use crate::commands::settings_backup::{Bundle, ProjectEntry, ProjectRef, RepoEntry};
use crate::db::Db;
use crate::device_sync::bundle::SyncPayload;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

// ---- Repo keys -------------------------------------------------------------------

/// `github:<owner>/<repo>`, lowercased (GitHub names are case-insensitive).
pub(crate) fn github_key(owner: &str, repo: &str) -> Option<String> {
    let owner = owner.trim();
    let repo = repo.trim();
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!(
        "github:{}/{}",
        owner.to_lowercase(),
        repo.to_lowercase()
    ))
}

/// A GitLab host without scheme or trailing slash, lowercased ("" when unknown).
pub(crate) fn normalize_host(host: &str) -> String {
    let h = host.trim().to_lowercase();
    let h = h
        .strip_prefix("https://")
        .or_else(|| h.strip_prefix("http://"))
        .unwrap_or(&h)
        .to_string();
    h.trim_end_matches('/').to_string()
}

/// `gitlab:<host>:<namespace/project>`, lowercased; `host` empty when unknown (matches any host).
pub(crate) fn gitlab_key(host: &str, path: &str) -> Option<String> {
    let path = path.trim().trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    Some(format!(
        "gitlab:{}:{}",
        normalize_host(host),
        path.to_lowercase()
    ))
}

/// `gitlab-id:<host>:<id>`: a numeric id only means something on a known host.
pub(crate) fn gitlab_id_key(host: &str, id: i64) -> Option<String> {
    let host = normalize_host(host);
    (!host.is_empty()).then(|| format!("gitlab-id:{host}:{id}"))
}

/// The repo keys of a project's repos plus its project-level GitHub repo. `gitlab_host`: the
/// host of the project's GitLab account ("" when unknown).
pub(crate) fn repo_keys_of(
    github_owner: Option<&str>,
    github_repo: Option<&str>,
    repos: &[RepoKeySource<'_>],
    gitlab_host: &str,
) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let (Some(o), Some(r)) = (github_owner, github_repo) {
        out.extend(github_key(o, r));
    }
    for r in repos {
        if r.provider == "gitlab" {
            if let Some(p) = r.gitlab_project_path {
                out.extend(gitlab_key(gitlab_host, p));
            }
            if let Some(id) = r.gitlab_project_id {
                out.extend(gitlab_id_key(gitlab_host, id));
            }
        } else if let (Some(o), Some(rp)) = (r.github_owner, r.github_repo) {
            out.extend(github_key(o, rp));
        }
    }
    out.into_iter().collect()
}

/// What [`repo_keys_of`] reads of one repo.
pub(crate) struct RepoKeySource<'a> {
    pub provider: &'a str,
    pub github_owner: Option<&'a str>,
    pub github_repo: Option<&'a str>,
    pub gitlab_project_path: Option<&'a str>,
    pub gitlab_project_id: Option<i64>,
}

impl<'a> From<&'a RepoEntry> for RepoKeySource<'a> {
    fn from(r: &'a RepoEntry) -> Self {
        Self {
            provider: r.provider.as_str(),
            github_owner: r.github_owner.as_deref(),
            github_repo: r.github_repo.as_deref(),
            gitlab_project_path: r.gitlab_project_path.as_deref(),
            gitlab_project_id: r.gitlab_project_id,
        }
    }
}

/// Two repo keys name the same repo: equal, or the same GitLab path where one host is unknown.
fn key_matches(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let split = |k: &str| {
        k.strip_prefix("gitlab:")
            .and_then(|rest| rest.rsplit_once(':'))
            .map(|(h, p)| (h.to_string(), p.to_string()))
    };
    match (split(a), split(b)) {
        (Some((ha, pa)), Some((hb, pb))) => pa == pb && (ha.is_empty() || hb.is_empty()),
        _ => false,
    }
}

fn overlaps(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| b.iter().any(|y| key_matches(x, y)))
}

/// Names compare trimmed and case-insensitively.
pub(crate) fn norm_name(name: &str) -> String {
    name.trim().to_lowercase()
}

// ---- The matcher (pure) ------------------------------------------------------------

/// A project as the source describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceProject {
    /// The source's project id, or `name:<normalized name>` for an older peer's bare reference.
    pub key: String,
    pub name: String,
    pub repo_keys: Vec<String>,
}

/// A project on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalProject {
    pub id: String,
    pub name: String,
    pub repo_keys: Vec<String>,
}

/// How (or why not) a source project matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum MatchOutcome {
    /// A remembered mapping (or the user's choice in this dialog).
    Mapped {
        id: String,
    },
    /// The only local project sharing a repo.
    Repo {
        id: String,
    },
    /// Same name, no repo info contradicting it.
    Name {
        id: String,
    },
    /// Remembered "don't match this project".
    Skipped,
    /// Several local projects share a repo (or the name, without repos). (The view lists them,
    /// with names, as `candidates`.)
    Ambiguous {
        #[serde(rename = "candidateIds")]
        candidates: Vec<String>,
    },
    /// Same name, but both have repos and none is shared.
    NameConflict {
        candidate: String,
    },
    /// Another source project matched the same local project.
    Duplicate {
        candidate: String,
    },
    Unmatched,
    /// No local project is this one (or the user chose so): the sync creates it here.
    Create,
}

/// The choice value (`device_sync_match_project`) meaning "create it on this machine".
pub(crate) const CREATE_CHOICE: &str = "__create__";

impl MatchOutcome {
    /// The local project it applies to.
    pub fn local_id(&self) -> Option<&str> {
        match self {
            MatchOutcome::Mapped { id } | MatchOutcome::Repo { id } | MatchOutcome::Name { id } => {
                Some(id)
            }
            _ => None,
        }
    }

    /// The user should pick (or skip).
    pub fn needs_choice(&self) -> bool {
        matches!(
            self,
            MatchOutcome::Ambiguous { .. }
                | MatchOutcome::NameConflict { .. }
                | MatchOutcome::Duplicate { .. }
                | MatchOutcome::Unmatched
        )
    }
}

/// Match one source project. `mapping`: `None` = nothing remembered, `Some(None)` = remembered
/// skip, `Some(Some(id))` = remembered local project (ignored when that project is gone).
pub(crate) fn match_project(
    src: &SourceProject,
    locals: &[LocalProject],
    mapping: Option<Option<&str>>,
) -> MatchOutcome {
    match mapping {
        Some(None) => return MatchOutcome::Skipped,
        // Chosen in the dialog: no local project (`resolve_payload` turns it into `Create`).
        Some(Some(CREATE_CHOICE)) => return MatchOutcome::Unmatched,
        Some(Some(id)) if locals.iter().any(|l| l.id == id) => {
            return MatchOutcome::Mapped { id: id.to_string() }
        }
        _ => {}
    }
    let by_repo: Vec<&LocalProject> = if src.repo_keys.is_empty() {
        Vec::new()
    } else {
        locals
            .iter()
            .filter(|l| overlaps(&src.repo_keys, &l.repo_keys))
            .collect()
    };
    match by_repo.as_slice() {
        [one] => return MatchOutcome::Repo { id: one.id.clone() },
        [] => {}
        // Several share a repo: the one that also has the source's name, if exactly one does.
        many => {
            return match by_same_name(many, &src.name) {
                Some(one) => MatchOutcome::Repo { id: one.id.clone() },
                None => MatchOutcome::Ambiguous {
                    candidates: many.iter().map(|l| l.id.clone()).collect(),
                },
            }
        }
    }
    let name = norm_name(&src.name);
    let by_name: Vec<&LocalProject> = locals
        .iter()
        .filter(|l| !name.is_empty() && norm_name(&l.name) == name)
        .collect();
    let one = match by_name.as_slice() {
        [] => return MatchOutcome::Unmatched,
        [one] => *one,
        // "shop" and "Shop" here: the exact spelling wins, if exactly one has it.
        many => match many
            .iter()
            .copied()
            .filter(|l| l.name.trim() == src.name.trim())
            .collect::<Vec<_>>()
            .as_slice()
        {
            [exact] => *exact,
            _ => {
                return MatchOutcome::Ambiguous {
                    candidates: many.iter().map(|l| l.id.clone()).collect(),
                }
            }
        },
    };
    // Both sides know their repos and none is shared: the same name is a coincidence or a repo
    // change — ask rather than guess.
    if !src.repo_keys.is_empty() && !one.repo_keys.is_empty() {
        return MatchOutcome::NameConflict {
            candidate: one.id.clone(),
        };
    }
    MatchOutcome::Name { id: one.id.clone() }
}

/// The only candidate with the source's name (trimmed, case-insensitive; when that still leaves
/// several, the only one spelled exactly the same).
fn by_same_name<'a>(candidates: &[&'a LocalProject], name: &str) -> Option<&'a LocalProject> {
    let norm = norm_name(name);
    let same: Vec<&LocalProject> = candidates
        .iter()
        .copied()
        .filter(|l| !norm.is_empty() && norm_name(&l.name) == norm)
        .collect();
    match same.as_slice() {
        [one] => Some(*one),
        [] => None,
        many => match many
            .iter()
            .copied()
            .filter(|l| l.name.trim() == name.trim())
            .collect::<Vec<_>>()
            .as_slice()
        {
            [exact] => Some(*exact),
            _ => None,
        },
    }
}

/// Match every source project, then ask about local projects claimed twice by AUTOMATIC
/// matches (repo / name): an explicit choice (a remembered mapping or this dialog's pick) is
/// final, so several source projects may be mapped on purpose to one local project; an
/// automatic match onto a local project something else already claims is asked.
/// `mapping`: source key → remembered / chosen local id (`None` = skip).
pub(crate) fn match_all(
    sources: &[SourceProject],
    locals: &[LocalProject],
    mapping: &HashMap<String, Option<String>>,
) -> BTreeMap<String, MatchOutcome> {
    let mut out: BTreeMap<String, MatchOutcome> = sources
        .iter()
        .map(|s| {
            let m = mapping.get(&s.key).map(|v| v.as_deref());
            (s.key.clone(), match_project(s, locals, m))
        })
        .collect();
    let mut by_target: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, o) in &out {
        if let Some(id) = o.local_id() {
            by_target
                .entry(id.to_string())
                .or_default()
                .push(key.clone());
        }
    }
    for (target, keys) in by_target.into_iter().filter(|(_, k)| k.len() > 1) {
        let automatic: Vec<String> = keys
            .into_iter()
            .filter(|k| !matches!(out.get(k), Some(MatchOutcome::Mapped { .. })))
            .collect();
        for k in automatic {
            out.insert(
                k,
                MatchOutcome::Duplicate {
                    candidate: target.clone(),
                },
            );
        }
    }
    out
}

// ---- Payload resolution ------------------------------------------------------------

/// The matching of one pulled payload, kept with the plan.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProjectResolution {
    pub sources: Vec<SourceProject>,
    pub outcomes: BTreeMap<String, MatchOutcome>,
    pub locals: Vec<LocalProject>,
    /// Source keys with a row in the mapping table.
    pub remembered: BTreeSet<String>,
    /// Notes / todos / threads per source key.
    pub items: BTreeMap<String, u32>,
    /// The user's choices in this dialog (not saved until the sync applies).
    pub overrides: BTreeMap<String, Option<String>>,
    /// Source keys the bundle has a project entry for (Projects sent).
    pub with_entry: BTreeSet<String>,
}

/// One source project as the dialog shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMatchView {
    pub source_key: String,
    pub source_name: String,
    pub repo_keys: Vec<String>,
    #[serde(flatten)]
    pub outcome: MatchOutcome,
    /// Name of the local project it applies to.
    pub local_name: Option<String>,
    /// Local projects to pick from first (ambiguous / name conflict / duplicate).
    pub candidates: Vec<LocalProjectView>,
    /// Remembered from an earlier sync, or chosen in this dialog.
    pub remembered: bool,
    /// Notes / todos / Slack threads of the bundle in it.
    pub items: u32,
    /// The source sent the project itself (Projects): it can be created here.
    pub can_create: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalProjectView {
    pub id: String,
    pub name: String,
}

impl ProjectResolution {
    pub fn views(&self) -> Vec<ProjectMatchView> {
        let name_of = |id: &str| {
            self.locals
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.name.clone())
        };
        let view = |id: &str| LocalProjectView {
            id: id.to_string(),
            name: name_of(id).unwrap_or_default(),
        };
        let mut out: Vec<ProjectMatchView> = self
            .sources
            .iter()
            .filter_map(|s| {
                let outcome = self.outcomes.get(&s.key)?.clone();
                let candidates = match &outcome {
                    MatchOutcome::Ambiguous { candidates } => {
                        candidates.iter().map(|c| view(c)).collect()
                    }
                    MatchOutcome::NameConflict { candidate }
                    | MatchOutcome::Duplicate { candidate } => vec![view(candidate)],
                    _ => Vec::new(),
                };
                Some(ProjectMatchView {
                    source_key: s.key.clone(),
                    source_name: s.name.clone(),
                    repo_keys: s.repo_keys.clone(),
                    local_name: outcome.local_id().and_then(name_of),
                    outcome,
                    candidates,
                    remembered: self.remembered.contains(&s.key)
                        || self.overrides.contains_key(&s.key),
                    items: self.items.get(&s.key).copied().unwrap_or(0),
                    can_create: self.with_entry.contains(&s.key),
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b.outcome
                .needs_choice()
                .cmp(&a.outcome.needs_choice())
                .then_with(|| norm_name(&a.source_name).cmp(&norm_name(&b.source_name)))
        });
        out
    }

    /// Local projects to pick from, by name.
    pub fn local_views(&self) -> Vec<LocalProjectView> {
        let mut v: Vec<LocalProjectView> = self
            .locals
            .iter()
            .map(|l| LocalProjectView {
                id: l.id.clone(),
                name: l.name.clone(),
            })
            .collect();
        v.sort_by_key(|l| norm_name(&l.name));
        v
    }

    /// The mapping rows an applied sync saves: the user's choices (skips included) and every
    /// project matched automatically.
    pub fn to_save(&self) -> Vec<(String, String, Option<String>)> {
        self.sources
            .iter()
            .filter_map(|s| {
                let local = match self.overrides.get(&s.key) {
                    // Saved once the project exists (`apply_plan`).
                    Some(Some(choice)) if choice == CREATE_CHOICE => return None,
                    Some(choice) => choice.clone(),
                    None => Some(self.outcomes.get(&s.key)?.local_id()?.to_string()),
                };
                Some((s.key.clone(), s.name.clone(), local))
            })
            .collect()
    }
}

/// Key of a bare project reference: its source id, else the id of the bundle's project of that
/// exact name (an older peer's bundle), else `name:<normalized name>`.
fn ref_key(r: &ProjectRef, by_name: &HashMap<&str, &str>) -> String {
    if let Some(id) = r.id.as_deref().filter(|id| !id.is_empty()) {
        return id.to_string();
    }
    let name = r.orig_name.as_deref().unwrap_or(&r.name);
    match by_name.get(name) {
        Some(id) => id.to_string(),
        None => format!("name:{}", norm_name(name)),
    }
}

/// Repo keys of a project entry: as the source computed them, else from its repos (an older
/// peer's bundle: GitLab hosts unknown).
fn entry_repo_keys(e: &ProjectEntry) -> Vec<String> {
    if !e.repo_keys.is_empty() {
        return e.repo_keys.clone();
    }
    let repos: Vec<RepoKeySource> = e.repos.iter().map(RepoKeySource::from).collect();
    repo_keys_of(
        e.github_owner.as_deref(),
        e.github_repo.as_deref(),
        &repos,
        "",
    )
}

fn refs_mut(b: &mut Bundle) -> impl Iterator<Item = &mut ProjectRef> {
    b.notes
        .iter_mut()
        .filter_map(|n| n.project.as_mut())
        .chain(b.todos.iter_mut().filter_map(|t| t.project.as_mut()))
        .chain(
            b.slack_threads
                .iter_mut()
                .filter_map(|t| t.project.as_mut()),
        )
        .chain(
            b.slack_customers
                .iter_mut()
                .filter_map(|c| c.project.as_mut()),
        )
}

/// Match the payload's projects (its project entries and every note / todo / thread reference)
/// and rewrite them: a matched one gets `local_id` and the local project's name, any other keeps
/// the source's name and no `local_id` (whatever the source sent in it). Idempotent: a re-run
/// (after a choice in the dialog) starts again from the source's names.
pub(crate) fn resolve_payload(
    payload: &mut SyncPayload,
    locals: Vec<LocalProject>,
    mapping: &HashMap<String, Option<String>>,
    overrides: &BTreeMap<String, Option<String>>,
) -> ProjectResolution {
    let bundle = &mut payload.bundle;
    for e in bundle.projects.iter_mut() {
        let orig = e.orig_name.get_or_insert_with(|| e.name.clone()).clone();
        e.name = orig;
    }
    for r in refs_mut(bundle) {
        let orig = r.orig_name.get_or_insert_with(|| r.name.clone()).clone();
        r.name = orig;
    }

    let mut sources: Vec<SourceProject> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut add =
        |key: String, name: &str, keys: Vec<String>, sources: &mut Vec<SourceProject>| match index
            .get(&key)
        {
            Some(&i) => {
                let s = &mut sources[i];
                for k in keys {
                    if !s.repo_keys.contains(&k) {
                        s.repo_keys.push(k);
                    }
                }
                s.repo_keys.sort();
            }
            None => {
                index.insert(key.clone(), sources.len());
                let mut keys = keys;
                keys.sort();
                keys.dedup();
                sources.push(SourceProject {
                    key,
                    name: name.to_string(),
                    repo_keys: keys,
                });
            }
        };
    // Keys from the source are normalized again here: never trust another machine's casing.
    let norm_keys = |keys: Vec<String>| -> Vec<String> {
        keys.into_iter()
            .map(|k| k.trim().to_lowercase())
            .filter(|k| !k.is_empty())
            .collect()
    };
    for e in &bundle.projects {
        add(
            e.id.clone(),
            &e.name,
            norm_keys(entry_repo_keys(e)),
            &mut sources,
        );
    }
    let by_name: HashMap<&str, &str> = bundle
        .projects
        .iter()
        .map(|e| (e.name.as_str(), e.id.as_str()))
        .collect();
    let mut items: BTreeMap<String, u32> = BTreeMap::new();
    let mut ref_keys: Vec<String> = Vec::new();
    for r in bundle
        .notes
        .iter()
        .filter_map(|n| n.project.as_ref())
        .chain(bundle.todos.iter().filter_map(|t| t.project.as_ref()))
        .chain(
            bundle
                .slack_threads
                .iter()
                .filter_map(|t| t.project.as_ref()),
        )
        .chain(
            bundle
                .slack_customers
                .iter()
                .filter_map(|c| c.project.as_ref()),
        )
    {
        let key = ref_key(r, &by_name);
        *items.entry(key.clone()).or_default() += 1;
        add(
            key.clone(),
            &r.name,
            norm_keys(r.repo_keys.clone()),
            &mut sources,
        );
        ref_keys.push(key);
    }
    drop(by_name);

    let mut merged = mapping.clone();
    for (k, v) in overrides {
        merged.insert(k.clone(), v.clone());
    }
    let mut outcomes = match_all(&sources, &locals, &merged);
    // A project the source sent that matches nothing here is created (unless skipped); so is one
    // the user chose to create.
    let with_entry: BTreeSet<String> = bundle.projects.iter().map(|e| e.id.clone()).collect();
    for (key, o) in outcomes.iter_mut() {
        let chosen = matches!(overrides.get(key), Some(Some(c)) if c == CREATE_CHOICE);
        if with_entry.contains(key) && (chosen || *o == MatchOutcome::Unmatched) {
            *o = MatchOutcome::Create;
        }
    }
    let outcomes = outcomes;
    let local_name = |key: &str| -> Option<(String, String)> {
        let id = outcomes.get(key)?.local_id()?;
        let l = locals.iter().find(|l| l.id == id)?;
        Some((l.id.clone(), l.name.clone()))
    };
    // Several source projects mapped on purpose to one local project: their notes / todos /
    // threads all attach to it, but only the first entry's project settings apply (one item per
    // local project).
    let mut claimed: BTreeSet<String> = BTreeSet::new();
    // Names already used here, for a project created next to a same-named one.
    let mut taken: BTreeSet<String> = locals.iter().map(|l| norm_name(&l.name)).collect();
    let mut created: HashMap<String, String> = HashMap::new();
    for e in bundle.projects.iter_mut() {
        e.create = false;
        e.sync_name = None;
        match local_name(&e.id).filter(|(id, _)| claimed.insert(id.clone())) {
            Some((id, name)) => {
                // The local project takes the source's name (a rename there), unless another
                // project here already has it.
                let source = e.name.trim().to_string();
                let clash = locals
                    .iter()
                    .any(|l| l.id != id && norm_name(&l.name) == norm_name(&source));
                e.sync_name = Some(if source.is_empty() || clash {
                    name.clone()
                } else {
                    source
                });
                e.local_id = Some(id);
                e.name = name;
                e.unmatched = false;
            }
            None => {
                e.local_id = None;
                e.unmatched = true;
                if outcomes.get(&e.id) == Some(&MatchOutcome::Create)
                    && !created.contains_key(&e.id)
                {
                    e.name = unique_name(&e.name, &mut taken);
                    e.create = true;
                    created.insert(e.id.clone(), e.name.clone());
                }
            }
        }
    }
    for (r, key) in refs_mut(bundle).zip(ref_keys.iter()) {
        r.create = None;
        match local_name(key) {
            Some((id, name)) => {
                r.local_id = Some(id);
                r.name = name;
            }
            None => {
                r.local_id = None;
                // In a project this sync creates: resolved once it exists, under its new name.
                if let Some(name) = created.get(key) {
                    r.create = Some(key.clone());
                    r.name = name.clone();
                }
            }
        }
    }
    ProjectResolution {
        remembered: mapping.keys().cloned().collect(),
        sources,
        outcomes,
        locals,
        items,
        overrides: overrides.clone(),
        with_entry,
    }
}

/// `name`, or `name (2)`, `name (3)`… when this machine already has a project of that name
/// (trimmed, case-insensitive); the result is added to `taken`.
fn unique_name(name: &str, taken: &mut BTreeSet<String>) -> String {
    let base = name.trim();
    let base = if base.is_empty() { "project" } else { base };
    let mut candidate = base.to_string();
    let mut n = 2;
    while taken.contains(&norm_name(&candidate)) {
        candidate = format!("{base} ({n})");
        n += 1;
    }
    taken.insert(norm_name(&candidate));
    candidate
}

// ---- DB ----------------------------------------------------------------------------

/// Every local project with its repo keys. The GitLab host is the project's default GitLab
/// account's (gitlab.com when that account has none), else the single host of its enabled GitLab
/// accounts, else unknown.
pub(crate) async fn load_local_projects(db: &Db) -> Result<Vec<LocalProject>, String> {
    Ok(load_projects_with_paths(db)
        .await?
        .into_iter()
        .map(|(p, _)| p)
        .collect())
}

async fn load_projects_with_paths(db: &Db) -> Result<Vec<(LocalProject, String)>, String> {
    let err = |e: sqlx::Error| e.to_string();
    type ProjectRow = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let projects: Vec<ProjectRow> =
        sqlx::query_as(
            "SELECT p.id, p.name, p.path, p.github_owner, p.github_repo, p.gitlab_account_id, ga.host \
             FROM projects p LEFT JOIN gitlab_accounts ga ON ga.id = p.gitlab_account_id ORDER BY p.name",
        )
        .fetch_all(db)
        .await
        .map_err(err)?;
    let enabled: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT x.project_id, a.host FROM project_gitlab_accounts x JOIN gitlab_accounts a ON a.id = x.account_id",
    )
    .fetch_all(db)
    .await
    .map_err(err)?;
    type RepoRow = (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
    );
    let repos: Vec<RepoRow> = sqlx::query_as(
        "SELECT project_id, provider, github_owner, github_repo, gitlab_project_path, gitlab_project_id FROM repos",
    )
    .fetch_all(db)
    .await
    .map_err(err)?;
    let account_host = |h: &Option<String>| {
        let h = h.as_deref().map(str::trim).unwrap_or("");
        normalize_host(if h.is_empty() { "gitlab.com" } else { h })
    };
    Ok(projects
        .into_iter()
        .map(|(id, name, path, owner, repo, gitlab_account, host)| {
            let host = if gitlab_account.is_some() {
                account_host(&host)
            } else {
                let hosts: BTreeSet<String> = enabled
                    .iter()
                    .filter(|(p, _)| *p == id)
                    .map(|(_, h)| account_host(h))
                    .collect();
                if hosts.len() == 1 {
                    hosts.into_iter().next().unwrap_or_default()
                } else {
                    String::new()
                }
            };
            let mine: Vec<RepoKeySource> = repos
                .iter()
                .filter(|r| r.0 == id)
                .map(|r| RepoKeySource {
                    provider: r.1.as_str(),
                    github_owner: r.2.as_deref(),
                    github_repo: r.3.as_deref(),
                    gitlab_project_path: r.4.as_deref(),
                    gitlab_project_id: r.5,
                })
                .collect();
            let repo_keys = repo_keys_of(owner.as_deref(), repo.as_deref(), &mine, &host);
            (
                LocalProject {
                    id,
                    name,
                    repo_keys,
                },
                path,
            )
        })
        .collect())
}

/// The remembered matches for one source device: source key → local id (`None` = skip).
pub(crate) async fn load_mapping(
    db: &Db,
    source_device_id: &str,
) -> Result<HashMap<String, Option<String>>, String> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT source_project_key, local_project_id FROM device_sync_project_map WHERE source_device_id = ?",
    )
    .bind(source_device_id)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.into_iter().collect())
}

/// Remember `rows` (`(source key, source name, local id or None = skip)`) for one source device.
/// A local project deleted meanwhile is skipped (its row would point nowhere).
pub(crate) async fn save_mapping(
    db: &Db,
    source_device_id: &str,
    rows: &[(String, String, Option<String>)],
) -> Result<(), String> {
    let now = chrono::Utc::now().to_rfc3339();
    for (key, name, local) in rows {
        let r = sqlx::query(
            "INSERT INTO device_sync_project_map (source_device_id, source_project_key, local_project_id, source_name, updated_at) \
             SELECT ?, ?, ?, ?, ? WHERE ? IS NULL OR EXISTS (SELECT 1 FROM projects WHERE id = ?) \
             ON CONFLICT (source_device_id, source_project_key) DO UPDATE SET \
               local_project_id = excluded.local_project_id, source_name = excluded.source_name, updated_at = excluded.updated_at",
        )
        .bind(source_device_id)
        .bind(key)
        .bind(local)
        .bind(name)
        .bind(&now)
        .bind(local)
        .bind(local)
        .execute(db)
        .await;
        if let Err(e) = r {
            return Err(e.to_string());
        }
    }
    Ok(())
}

/// Resolve a pulled payload against this machine (local projects + the remembered mapping).
pub(crate) async fn resolve_against(
    db: &Db,
    source_device_id: &str,
    payload: &mut SyncPayload,
    overrides: &BTreeMap<String, Option<String>>,
) -> Result<ProjectResolution, String> {
    let locals = load_local_projects(db).await?;
    let mapping = load_mapping(db, source_device_id).await?;
    let mut resolution = resolve_payload(payload, locals, &mapping, overrides);
    // A project an earlier sync brought here and the user deleted since (its mapping went with
    // it): the plan keeps it deleted, so it is shown as skipped, not created.
    let synced_before: BTreeSet<String> = sqlx::query_scalar(
        "SELECT key FROM device_sync_base WHERE source_device_id = ? AND kind = 'projects'",
    )
    .bind(source_device_id)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?
    .into_iter()
    .collect();
    keep_deleted_projects(payload, &mut resolution, &synced_before);
    Ok(resolution)
}

/// Turn the automatic "create" of a project whose name has a base row (synced before, deleted
/// here since) into "skipped": no project entry creates it and no reference waits for it. A
/// "create" the user chose in this dialog stays.
pub(crate) fn keep_deleted_projects(
    payload: &mut SyncPayload,
    resolution: &mut ProjectResolution,
    synced_before: &BTreeSet<String>,
) {
    let mut skipped: BTreeSet<String> = BTreeSet::new();
    for e in payload.bundle.projects.iter_mut().filter(|e| e.create) {
        let chosen = matches!(resolution.overrides.get(&e.id), Some(Some(c)) if c == CREATE_CHOICE);
        let source_name = e.orig_name.clone().unwrap_or_else(|| e.name.clone());
        if chosen || !synced_before.contains(&source_name) {
            continue;
        }
        e.create = false;
        e.name = source_name;
        // Keyed by its name again, so the plan item meets its base row (kept deleted).
        e.unmatched = false;
        resolution
            .outcomes
            .insert(e.id.clone(), MatchOutcome::Skipped);
        skipped.insert(e.id.clone());
    }
    for r in refs_mut(&mut payload.bundle) {
        if r.create.as_ref().is_some_and(|k| skipped.contains(k)) {
            r.create = None;
            if let Some(orig) = &r.orig_name {
                r.name = orig.clone();
            }
        }
    }
}

/// Source side: give every project entry and project reference of an outgoing bundle the
/// source project's id and repo keys, so the puller can match it even when the Projects category
/// isn't sent. A reference finds its project by path, then by name.
pub(crate) async fn enrich_bundle(db: &Db, bundle: &mut Bundle) -> Result<(), String> {
    let projects = load_projects_with_paths(db).await?;
    for e in bundle.projects.iter_mut() {
        if let Some((p, _)) = projects.iter().find(|(p, _)| p.id == e.id) {
            e.repo_keys = p.repo_keys.clone();
        }
    }
    for r in refs_mut(bundle) {
        let found = projects
            .iter()
            .find(|(_, path)| *path == r.path)
            .or_else(|| projects.iter().find(|(p, _)| p.name == r.name));
        if let Some((p, _)) = found {
            r.id = Some(p.id.clone());
            r.repo_keys = p.repo_keys.clone();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(key: &str, name: &str, keys: &[&str]) -> SourceProject {
        SourceProject {
            key: key.into(),
            name: name.into(),
            repo_keys: keys.iter().map(|k| k.to_string()).collect(),
        }
    }

    fn local(id: &str, name: &str, keys: &[&str]) -> LocalProject {
        LocalProject {
            id: id.into(),
            name: name.into(),
            repo_keys: keys.iter().map(|k| k.to_string()).collect(),
        }
    }

    fn gh(o: &str, r: &str) -> String {
        github_key(o, r).unwrap()
    }

    #[test]
    fn keys_normalize_case_hosts_and_suffixes() {
        assert_eq!(gh("Acme", "Shop.git"), "github:acme/shop");
        assert_eq!(github_key(" ", "x"), None);
        assert_eq!(
            gitlab_key("https://GitLab.Example.com/", "/Group/Sub/Proj.git").unwrap(),
            "gitlab:gitlab.example.com:group/sub/proj"
        );
        assert_eq!(gitlab_key("", "g/p").unwrap(), "gitlab::g/p");
        assert_eq!(gitlab_id_key("", 7), None);
        assert_eq!(
            gitlab_id_key("gitlab.com", 7).unwrap(),
            "gitlab-id:gitlab.com:7"
        );
        // Unknown host matches any host; two known hosts must agree.
        assert!(key_matches("gitlab::g/p", "gitlab:gitlab.com:g/p"));
        assert!(!key_matches("gitlab:a.com:g/p", "gitlab:b.com:g/p"));
        assert!(key_matches("gitlab:host:8443:g/p", "gitlab:host:8443:g/p"));
        assert!(!key_matches("gitlab::g/p", "gitlab::g/q"));
        let repos = [RepoKeySource {
            provider: "gitlab",
            github_owner: None,
            github_repo: None,
            gitlab_project_path: Some("G/P"),
            gitlab_project_id: Some(3),
        }];
        assert_eq!(
            repo_keys_of(Some("Acme"), Some("Shop"), &repos, "gitlab.com"),
            vec![
                "github:acme/shop",
                "gitlab-id:gitlab.com:3",
                "gitlab:gitlab.com:g/p"
            ]
        );
    }

    #[test]
    fn a_remembered_mapping_wins_over_repo_and_name() {
        let locals = [
            local("l1", "shop", &["github:acme/shop"]),
            local("l2", "renamed", &[]),
        ];
        let s = src("s1", "shop", &["github:acme/shop"]);
        assert_eq!(
            match_project(&s, &locals, Some(Some("l2"))),
            MatchOutcome::Mapped { id: "l2".into() }
        );
        assert_eq!(
            match_project(&s, &locals, Some(None)),
            MatchOutcome::Skipped
        );
        // A mapping to a project gone here is ignored.
        assert_eq!(
            match_project(&s, &locals, Some(Some("gone"))),
            MatchOutcome::Repo { id: "l1".into() }
        );
    }

    #[test]
    fn a_single_repo_overlap_matches_whatever_the_names() {
        let locals = [
            local("l1", "Webshop", &["github:acme/api", "github:acme/web"]),
            local("l2", "shop", &[]),
        ];
        // Multi-repo projects sharing only one repo still match.
        let s = src("s1", "shop", &["github:acme/web", "github:acme/mobile"]);
        assert_eq!(
            match_project(&s, &locals, None),
            MatchOutcome::Repo { id: "l1".into() }
        );
        // GitHub keys compare case-insensitively.
        let s = src("s1", "x", &[&gh("ACME", "Web")]);
        assert_eq!(
            match_project(&s, &locals, None),
            MatchOutcome::Repo { id: "l1".into() }
        );
    }

    #[test]
    fn several_repo_candidates_are_ambiguous() {
        let locals = [
            local("l1", "a", &["github:acme/core"]),
            local("l2", "b", &["github:acme/core"]),
        ];
        let s = src("s1", "core", &["github:acme/core"]);
        assert_eq!(
            match_project(&s, &locals, None),
            MatchOutcome::Ambiguous {
                candidates: vec!["l1".into(), "l2".into()]
            }
        );
    }

    #[test]
    fn without_repos_the_name_decides_case_and_space_insensitive() {
        let locals = [local("l1", "My Shop", &[]), local("l2", "other", &[])];
        assert_eq!(
            match_project(&src("s1", "  my shop ", &[]), &locals, None),
            MatchOutcome::Name { id: "l1".into() }
        );
        assert_eq!(
            match_project(&src("s1", "nope", &[]), &locals, None),
            MatchOutcome::Unmatched
        );
        // A source with repos and a local without any: nothing contradicts the name.
        assert_eq!(
            match_project(&src("s1", "MY SHOP", &["github:a/b"]), &locals, None),
            MatchOutcome::Name { id: "l1".into() }
        );
        // Two local projects of that name.
        let twins = [local("l1", "shop", &[]), local("l2", "Shop", &[])];
        assert!(matches!(
            match_project(&src("s1", "SHOP", &[]), &twins, None),
            MatchOutcome::Ambiguous { .. }
        ));
    }

    #[test]
    fn a_name_contradicted_by_repos_is_asked() {
        let locals = [local("l1", "shop", &["github:acme/old-shop"])];
        let s = src("s1", "Shop", &["github:acme/new-shop"]);
        assert_eq!(
            match_project(&s, &locals, None),
            MatchOutcome::NameConflict {
                candidate: "l1".into()
            }
        );
        // …but a source without repos (older peer reference) still matches by name.
        assert_eq!(
            match_project(&src("name:shop", "shop", &[]), &locals, None),
            MatchOutcome::Name { id: "l1".into() }
        );
    }

    #[test]
    fn two_sources_on_one_local_project_are_asked_unless_one_is_remembered() {
        let locals = [local("l1", "shop", &["github:acme/shop"])];
        let sources = [
            src("s1", "shop", &["github:acme/shop"]),
            src("s2", "shop-copy", &["github:acme/shop"]),
        ];
        let out = match_all(&sources, &locals, &HashMap::new());
        assert_eq!(
            out["s1"],
            MatchOutcome::Duplicate {
                candidate: "l1".into()
            }
        );
        assert_eq!(
            out["s2"],
            MatchOutcome::Duplicate {
                candidate: "l1".into()
            }
        );
        let mapping = HashMap::from([("s2".to_string(), Some("l1".to_string()))]);
        let out = match_all(&sources, &locals, &mapping);
        assert_eq!(out["s2"], MatchOutcome::Mapped { id: "l1".into() });
        assert_eq!(
            out["s1"],
            MatchOutcome::Duplicate {
                candidate: "l1".into()
            }
        );
        // Both chosen explicitly: final, many-to-one allowed (no deadlock on later syncs).
        let mapping = HashMap::from([
            ("s1".to_string(), Some("l1".to_string())),
            ("s2".to_string(), Some("l1".to_string())),
        ]);
        let out = match_all(&sources, &locals, &mapping);
        assert_eq!(out["s1"], MatchOutcome::Mapped { id: "l1".into() });
        assert_eq!(out["s2"], MatchOutcome::Mapped { id: "l1".into() });
    }

    #[test]
    fn explicit_many_to_one_survives_resolution_and_is_saved_and_reused() {
        let mk = || {
            payload(serde_json::json!({
                "projects": [
                    { "id": "s1", "name": "a", "path": "/a", "default_engine": "claude", "created_at": "" },
                    { "id": "s2", "name": "b", "path": "/b", "default_engine": "claude", "created_at": "" },
                ],
                "notes": [
                    { "id": "n1", "title": "x", "content": "", "position": 0, "created_at": "", "updated_at": "", "project": { "name": "a", "path": "/a", "id": "s1" } },
                    { "id": "n2", "title": "y", "content": "", "position": 0, "created_at": "", "updated_at": "", "project": { "name": "b", "path": "/b", "id": "s2" } },
                ],
            }))
        };
        let locals = vec![local("l1", "shop", &[])];
        let picks = BTreeMap::from([
            ("s1".to_string(), Some("l1".to_string())),
            ("s2".to_string(), Some("l1".to_string())),
        ]);
        let mut p = mk();
        let r = resolve_payload(&mut p, locals.clone(), &HashMap::new(), &picks);
        assert!(p
            .bundle
            .notes
            .iter()
            .all(|n| n.project.as_ref().unwrap().local_id.as_deref() == Some("l1")));
        // Only the first entry carries the project settings; the second never pairs with it.
        let e: Vec<(Option<&str>, bool)> = p
            .bundle
            .projects
            .iter()
            .map(|e| (e.local_id.as_deref(), e.unmatched))
            .collect();
        assert_eq!(e, vec![(Some("l1"), false), (None, true)]);
        let saved: HashMap<String, Option<String>> =
            r.to_save().into_iter().map(|(k, _, v)| (k, v)).collect();
        // Next sync, from the saved rows alone: still both on l1, nothing asked.
        let mut p = mk();
        let r = resolve_payload(&mut p, locals, &saved, &BTreeMap::new());
        assert!(
            r.outcomes.values().all(|o| o.local_id() == Some("l1")),
            "{:?}",
            r.outcomes
        );
    }

    #[test]
    fn ties_prefer_the_same_name_then_the_exact_spelling() {
        // A repo shared by several: the one with the source's name wins.
        let locals = [
            local("l1", "core-api", &["github:a/core"]),
            local("l2", "Shop", &["github:a/core"]),
        ];
        assert_eq!(
            match_project(&src("s", " shop ", &["github:a/core"]), &locals, None),
            MatchOutcome::Repo { id: "l2".into() }
        );
        assert!(matches!(
            match_project(&src("s", "other", &["github:a/core"]), &locals, None),
            MatchOutcome::Ambiguous { .. }
        ));
        // …and among same names, the exact spelling.
        let locals = [
            local("l1", "shop", &["github:a/core"]),
            local("l2", "Shop", &["github:a/core"]),
        ];
        assert_eq!(
            match_project(&src("s", "Shop", &["github:a/core"]), &locals, None),
            MatchOutcome::Repo { id: "l2".into() }
        );
        assert!(matches!(
            match_project(&src("s", "SHOP", &["github:a/core"]), &locals, None),
            MatchOutcome::Ambiguous { .. }
        ));
        // Name only: "shop" and "Shop" here, the source's exact spelling decides.
        let locals = [local("l1", "shop", &[]), local("l2", "Shop", &[])];
        assert_eq!(
            match_project(&src("s", "Shop", &[]), &locals, None),
            MatchOutcome::Name { id: "l2".into() }
        );
        assert!(matches!(
            match_project(&src("s", "SHOP", &[]), &locals, None),
            MatchOutcome::Ambiguous { .. }
        ));
        // The exact one still can't contradict repo info.
        let locals = [
            local("l1", "shop", &[]),
            local("l2", "Shop", &["github:a/old"]),
        ];
        assert_eq!(
            match_project(&src("s", "Shop", &["github:a/new"]), &locals, None),
            MatchOutcome::NameConflict {
                candidate: "l2".into()
            }
        );
    }

    fn payload(v: serde_json::Value) -> SyncPayload {
        let mut b = serde_json::json!({ "format": "devdy-settings-backup", "version": 1, "exported_at": "" });
        for (k, val) in v.as_object().unwrap() {
            b[k] = val.clone();
        }
        SyncPayload {
            bundle: serde_json::from_value(b).unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn payload_refs_get_the_local_project_and_old_bundles_match_by_name() {
        let mut p = payload(serde_json::json!({
            "notes": [
                // A new peer: id + repo keys, renamed on the source.
                { "id": "n1", "title": "a", "content": "", "position": 0, "created_at": "", "updated_at": "",
                  "project": { "name": "Shop v2", "path": "/src/shop", "id": "sp1", "repo_keys": ["github:acme/shop"] } },
                // An older peer: name + path only, different case. A forged local id is dropped.
                { "id": "n2", "title": "b", "content": "", "position": 0, "created_at": "", "updated_at": "",
                  "project": { "name": "BLOG", "path": "/src/blog", "local_id": "l-evil" } },
                { "id": "n3", "title": "c", "content": "", "position": 0, "created_at": "", "updated_at": "",
                  "project": { "name": "ghost", "path": "/src/ghost" } },
            ],
        }));
        let locals = vec![
            local("l1", "shop", &["github:acme/shop"]),
            local("l2", "blog", &[]),
        ];
        let r = resolve_payload(&mut p, locals.clone(), &HashMap::new(), &BTreeMap::new());
        let refs: Vec<(String, Option<String>)> = p
            .bundle
            .notes
            .iter()
            .map(|n| {
                n.project
                    .as_ref()
                    .map(|r| (r.name.clone(), r.local_id.clone()))
                    .unwrap()
            })
            .collect();
        assert_eq!(
            refs,
            vec![
                ("shop".into(), Some("l1".into())),
                ("blog".into(), Some("l2".into())),
                ("ghost".into(), None),
            ]
        );
        assert_eq!(
            r.outcomes["name:blog"],
            MatchOutcome::Name { id: "l2".into() }
        );
        assert_eq!(r.outcomes["name:ghost"], MatchOutcome::Unmatched);
        // Saved: the automatic matches only.
        let mut saved = r.to_save();
        saved.sort();
        assert_eq!(
            saved,
            vec![
                ("name:blog".into(), "BLOG".into(), Some("l2".into())),
                ("sp1".into(), "Shop v2".into(), Some("l1".into()))
            ]
        );
        // A choice in the dialog re-resolves from the source's names (idempotent).
        let overrides = BTreeMap::from([
            ("name:ghost".to_string(), Some("l2".to_string())),
            ("name:blog".to_string(), None),
        ]);
        let r = resolve_payload(&mut p, locals, &HashMap::new(), &overrides);
        let n2 = p.bundle.notes[1].project.as_ref().unwrap();
        assert_eq!((n2.name.as_str(), n2.local_id.as_deref()), ("BLOG", None));
        let n3 = p.bundle.notes[2].project.as_ref().unwrap();
        assert_eq!(
            (n3.name.as_str(), n3.local_id.as_deref()),
            ("blog", Some("l2"))
        );
        assert!(r
            .views()
            .iter()
            .all(|v| v.source_key != "name:ghost" || v.remembered));
    }

    #[test]
    fn project_entries_and_their_refs_share_one_match() {
        let mut p = payload(serde_json::json!({
            "projects": [{ "id": "sp1", "name": "Shop", "path": "/src/shop", "default_engine": "claude", "created_at": "",
                "repos": [{ "name": "api", "path": "/src/shop/api", "github_owner": "Acme", "github_repo": "API", "created_at": "" }] }],
            // An older peer's reference: no id, linked to the entry by its exact name.
            "todos": [{ "id": "t1", "text": "x", "done": false, "position": 0, "created_at": "",
                "project": { "name": "Shop", "path": "/src/shop" } }],
        }));
        let locals = vec![local("l1", "backend", &["github:acme/api"])];
        let r = resolve_payload(&mut p, locals, &HashMap::new(), &BTreeMap::new());
        assert_eq!(r.sources.len(), 1);
        assert_eq!(r.outcomes["sp1"], MatchOutcome::Repo { id: "l1".into() });
        let e = &p.bundle.projects[0];
        assert_eq!(
            (e.name.as_str(), e.local_id.as_deref(), e.unmatched),
            ("backend", Some("l1"), false)
        );
        assert_eq!(e.orig_name.as_deref(), Some("Shop"));
        let t = p.bundle.todos[0].project.as_ref().unwrap();
        assert_eq!(
            (t.name.as_str(), t.local_id.as_deref()),
            ("backend", Some("l1"))
        );
        assert_eq!(r.views()[0].items, 1);
        let v = serde_json::to_value(&r.views()[0]).unwrap();
        assert_eq!(
            (
                v["status"].as_str(),
                v["id"].as_str(),
                v["localName"].as_str()
            ),
            (Some("repo"), Some("l1"), Some("backend"))
        );
    }

    #[test]
    fn views_serialize_flat_and_list_choices_first() {
        let mut p = payload(serde_json::json!({ "notes": [
            { "id": "n1", "title": "a", "content": "", "position": 0, "created_at": "", "updated_at": "",
              "project": { "name": "core", "path": "/s", "id": "s1", "repo_keys": ["github:a/core"] } },
            { "id": "n2", "title": "b", "content": "", "position": 0, "created_at": "", "updated_at": "",
              "project": { "name": "Alpha", "path": "/t" } },
        ]}));
        let locals = vec![
            local("l1", "x", &["github:a/core"]),
            local("l2", "y", &["github:a/core"]),
            local("l3", "alpha", &[]),
        ];
        let r = resolve_payload(&mut p, locals, &HashMap::new(), &BTreeMap::new());
        let v = serde_json::to_value(r.views()).unwrap();
        assert_eq!(v[0]["status"], "ambiguous");
        assert_eq!(
            v[0]["candidates"],
            serde_json::json!([{ "id": "l1", "name": "x" }, { "id": "l2", "name": "y" }])
        );
        assert_eq!(v[1]["status"], "name");
        assert_eq!(
            r.local_views()
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "x", "y"]
        );
    }
}
