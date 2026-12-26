//! Skill / rule group requests from the built-in `devdy` MCP server
//! (`sidecar-mcp/lib/group-tools.mjs`).
//!
//! The MCP server could read the group tables itself, but changing a group's
//! members must also reach every project that enabled the group (apply new
//! members, remove dropped ones the group brought in) — logic that lives in
//! `commands::groups`. So every group tool comes here and runs the same
//! `*_inner` functions as the Skills / Rules screens. Fail-closed like the rest
//! of the broker: only a live run of the claimed project may ask. Whether a
//! change is allowed at all is decided earlier by the run's permission prompt
//! (only the read-only tools are auto-allowed, see `runs::permission`).
//!
//! `argv = [op, kind]` with `kind` = `skill` | `rule`; the arguments are in
//! `payload`. Groups and items are named by id or (case-insensitive) name.
//!
//! - `list` `{item?}`: groups with member counts; with `item`, only the groups
//!   containing that item.
//! - `create` `{name, description?, color?, items?}`
//! - `update` `{group, name?, description?, color?}` — omitted fields are kept,
//!   `color: null` clears it.
//! - `delete` `{group}` — members and project links go; items stay applied.
//! - `members` `{group}`
//! - `set_members` `{group, items?, add?, remove?}` — `items` replaces the list,
//!   then `add` / `remove` are applied; projects running the group follow.

use serde_json::{json, Value};

use super::{audit, ApproverResolver, BrokerRequest, BrokerResponse};
use crate::commands::groups::{
    self, CreateGroupPayload, Group, GroupApplyOutcome, GroupKind, UpdateGroupPayload,
};
use crate::db::Db;

pub const TOOL: &str = "groups";

/// Badge tones the UI can render (`GROUP_COLORS` in `src/stores/groups.ts`).
const COLORS: &[&str] = &["primary", "info", "success", "warning", "neutral"];

pub async fn process(
    req: &BrokerRequest,
    db: &Db,
    resolver: &dyn ApproverResolver,
) -> BrokerResponse {
    let _sync = crate::sync_freeze::shared_wait().await;
    let run_id = req.run_id.as_deref().unwrap_or("?");
    let deny = |reason: &str| {
        audit::audit_request(run_id, TOOL, &req.argv, "deny", Some(reason));
        BrokerResponse::deny(reason)
    };
    match req.run_id.as_deref().and_then(|r| resolver.run_project(r)) {
        None => return deny("no live run for this request"),
        Some(p) if p != req.project_id => return deny("run does not belong to this project"),
        Some(_) => {}
    }
    let (Some(op), Some(kind)) = (req.argv.first(), req.argv.get(1)) else {
        return deny("expected argv [op, kind]");
    };
    let kind = match GroupKind::parse(kind) {
        Ok(k) => k,
        Err(e) => return deny(&e),
    };
    let empty = json!({});
    let payload = req.payload.as_ref().unwrap_or(&empty);
    match run(db, kind, op, payload).await {
        Ok(data) => {
            audit::audit_request(run_id, TOOL, &req.argv, "allow", None);
            BrokerResponse {
                decision: "allow".into(),
                data: Some(data),
                ..Default::default()
            }
        }
        Err(e) => deny(&e),
    }
}

async fn run(db: &Db, kind: GroupKind, op: &str, p: &Value) -> Result<Value, String> {
    match op {
        "list" => {
            let mut list = groups::list_groups_inner(db, kind).await?;
            if let Some(item) = opt_str(p, "item")? {
                let (item_id, _) = resolve_item(&groups::list_items(db, kind).await?, item)?;
                let holding: Vec<String> = groups::get_item_groups_inner(db, kind)
                    .await?
                    .into_iter()
                    .filter(|(i, _)| *i == item_id)
                    .map(|(_, g)| g)
                    .collect();
                list.retain(|g| holding.contains(&g.id));
            }
            to_value(&list)
        }
        "create" => {
            let name = opt_str(p, "name")?.unwrap_or("").trim().to_string();
            let list = groups::list_groups_inner(db, kind).await?;
            ensure_unique_name(&list, &name, None)?;
            let items = match p.get("items") {
                Some(v) => Some(resolve_items(
                    &groups::list_items(db, kind).await?,
                    str_list(v, "items")?,
                )?),
                None => None,
            };
            let group = groups::create_group_inner(
                db,
                kind,
                CreateGroupPayload {
                    name,
                    description: opt_str(p, "description")?.unwrap_or("").to_string(),
                    color: color(p)?.flatten(),
                },
            )
            .await?;
            match items {
                Some(ids) if !ids.is_empty() => members_result(db, kind, &group, ids).await,
                _ => to_value(&group),
            }
        }
        "update" => {
            let list = groups::list_groups_inner(db, kind).await?;
            let current = resolve_group(&list, req_str(p, "group")?)?.clone();
            let name = match opt_str(p, "name")? {
                Some(n) => n.trim().to_string(),
                None => current.name.clone(),
            };
            ensure_unique_name(&list, &name, Some(&current.id))?;
            let group = groups::update_group_inner(
                db,
                kind,
                UpdateGroupPayload {
                    id: current.id,
                    name,
                    description: opt_str(p, "description")?
                        .map(str::to_string)
                        .unwrap_or(current.description),
                    color: color(p)?.unwrap_or(current.color),
                },
            )
            .await?;
            to_value(&group)
        }
        "delete" => {
            let list = groups::list_groups_inner(db, kind).await?;
            let group = resolve_group(&list, req_str(p, "group")?)?;
            groups::delete_group_inner(db, kind, &group.id).await?;
            to_value(group)
        }
        "members" => {
            let list = groups::list_groups_inner(db, kind).await?;
            let group = resolve_group(&list, req_str(p, "group")?)?;
            let ids = groups::member_ids(db, kind, &group.id).await?;
            let items = groups::list_items(db, kind).await?;
            Ok(json!({ "group": group, "members": labelled(&items, &ids) }))
        }
        "set_members" => {
            let list = groups::list_groups_inner(db, kind).await?;
            let group = resolve_group(&list, req_str(p, "group")?)?;
            let items = groups::list_items(db, kind).await?;
            let mut ids = match p.get("items") {
                Some(v) => resolve_items(&items, str_list(v, "items")?)?,
                None => groups::member_ids(db, kind, &group.id).await?,
            };
            if let Some(v) = p.get("add") {
                for id in resolve_items(&items, str_list(v, "add")?)? {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            if let Some(v) = p.get("remove") {
                let drop = resolve_items(&items, str_list(v, "remove")?)?;
                ids.retain(|id| !drop.contains(id));
            }
            if p.get("items").is_none() && p.get("add").is_none() && p.get("remove").is_none() {
                return Err("pass items, add or remove".into());
            }
            members_result(db, kind, group, ids).await
        }
        _ => Err(format!("unknown op: {op}")),
    }
}

/// Write the membership through `set_group_members_inner` (which reconciles the
/// projects running the group) and report the new list with its outcome.
async fn members_result(
    db: &Db,
    kind: GroupKind,
    group: &Group,
    ids: Vec<String>,
) -> Result<Value, String> {
    let outcome: GroupApplyOutcome =
        groups::set_group_members_inner(db, kind, &group.id, ids).await?;
    let ids = groups::member_ids(db, kind, &group.id).await?;
    let items = groups::list_items(db, kind).await?;
    let group = groups::list_groups_inner(db, kind)
        .await?
        .into_iter()
        .find(|g| g.id == group.id)
        .ok_or("group vanished")?;
    Ok(json!({ "group": group, "members": labelled(&items, &ids), "outcome": outcome }))
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn labelled(items: &[(String, String)], ids: &[String]) -> Vec<Value> {
    ids.iter()
        .map(|id| {
            let name = items
                .iter()
                .find(|(i, _)| i == id)
                .map(|(_, n)| n.as_str())
                .unwrap_or(id);
            json!({ "id": id, "name": name })
        })
        .collect()
}

fn opt_str<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn req_str<'a>(p: &'a Value, key: &str) -> Result<&'a str, String> {
    opt_str(p, key)?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

fn str_list<'a>(v: &'a Value, key: &str) -> Result<Vec<&'a str>, String> {
    let Value::Array(a) = v else {
        return Err(format!("{key} must be a list of strings"));
    };
    a.iter()
        .map(|x| {
            x.as_str()
                .ok_or_else(|| format!("{key} must be a list of strings"))
        })
        .collect()
}

/// `None` = not given (keep), `Some(None)` = clear, `Some(Some(c))` = set.
fn color(p: &Value) -> Result<Option<Option<String>>, String> {
    match p.get("color") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(c)) if c.is_empty() || c == "none" => Ok(Some(None)),
        Some(Value::String(c)) if COLORS.contains(&c.as_str()) => Ok(Some(Some(c.clone()))),
        Some(_) => Err(format!("color must be one of: {}, none", COLORS.join(", "))),
    }
}

/// Names identify groups in the MCP tools, so keep them unique per kind.
fn ensure_unique_name(list: &[Group], name: &str, except: Option<&str>) -> Result<(), String> {
    if list
        .iter()
        .any(|g| Some(g.id.as_str()) != except && g.name.eq_ignore_ascii_case(name))
    {
        return Err(format!("a group named \"{name}\" already exists"));
    }
    Ok(())
}

fn resolve_group<'a>(list: &'a [Group], want: &str) -> Result<&'a Group, String> {
    let want = want.trim();
    if let Some(g) = list.iter().find(|g| g.id == want) {
        return Ok(g);
    }
    let hits: Vec<&Group> = list
        .iter()
        .filter(|g| g.name.eq_ignore_ascii_case(want))
        .collect();
    match hits.as_slice() {
        [g] => Ok(g),
        [] => Err(format!("group not found: {want}")),
        _ => Err(format!(
            "several groups are named \"{want}\"; use an id: {}",
            hits.iter()
                .map(|g| g.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn resolve_item(items: &[(String, String)], want: &str) -> Result<(String, String), String> {
    let want = want.trim();
    if let Some(i) = items.iter().find(|(id, _)| id == want) {
        return Ok(i.clone());
    }
    let hits: Vec<_> = items
        .iter()
        .filter(|(_, n)| n.eq_ignore_ascii_case(want))
        .collect();
    match hits.as_slice() {
        [i] => Ok((*i).clone()),
        [] => Err(format!("not found: {want}")),
        _ => Err(format!("several items are named \"{want}\"; use an id")),
    }
}

/// All or nothing: one unknown name rejects the whole list. Duplicates collapse.
fn resolve_items(items: &[(String, String)], wants: Vec<&str>) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    let mut missing = Vec::new();
    for w in wants {
        match resolve_item(items, w) {
            Ok((id, _)) if !ids.contains(&id) => ids.push(id),
            Ok(_) => {}
            Err(_) => missing.push(w.trim().to_string()),
        }
    }
    if !missing.is_empty() {
        return Err(format!("not found: {}", missing.join(", ")));
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runs::broker::approver::{Approver, FixedApprover};
    use async_trait::async_trait;
    use sqlx::sqlite::SqlitePoolOptions;
    use sqlx::Row;
    use std::sync::Arc;

    struct Live;
    #[async_trait]
    impl ApproverResolver for Live {
        async fn resolve(&self, _run_id: Option<&str>) -> Option<Arc<dyn Approver>> {
            Some(Arc::new(FixedApprover(true)))
        }
        fn run_project(&self, run_id: &str) -> Option<String> {
            (run_id == "r1").then(|| "p1".to_string())
        }
    }

    async fn db() -> Db {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    /// A project folder and a rule whose source file exists, so applying it works.
    async fn project_with_rules(db: &Db, label: &str, rules: &[&str]) {
        let dir = std::env::temp_dir().join(format!(
            "devdy-broker-groups-{}-{}",
            label,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'proj', ?, '2026-01-01')")
            .bind(dir.to_string_lossy().to_string())
            .execute(db)
            .await
            .unwrap();
        for id in rules {
            let source = dir.join(format!("{id}.md"));
            std::fs::write(&source, format!("# {id}\n")).unwrap();
            sqlx::query(
                "INSERT INTO rules (id, name, description, target, source_path, updated_at)
                 VALUES (?, ?, '', 'claude', ?, '2026-01-01')",
            )
            .bind(format!("id-{id}"))
            .bind(id)
            .bind(source.to_string_lossy().to_string())
            .execute(db)
            .await
            .unwrap();
        }
    }

    async fn call(db: &Db, op: &str, kind: &str, payload: Value) -> BrokerResponse {
        let req: BrokerRequest = serde_json::from_value(json!({
            "project_id": "p1", "run_id": "r1", "tool": TOOL, "argv": [op, kind], "payload": payload,
        }))
        .unwrap();
        process(&req, db, &Live).await
    }

    fn ok(resp: BrokerResponse) -> Value {
        assert_eq!(resp.decision, "allow", "{:?}", resp.reason);
        resp.data.unwrap()
    }

    #[tokio::test]
    async fn only_a_live_run_of_the_claimed_project_may_ask() {
        let db = db().await;
        for json in [
            r#"{"project_id":"p2","run_id":"r1","tool":"groups","argv":["list","skill"]}"#,
            r#"{"project_id":"p1","run_id":"r9","tool":"groups","argv":["list","skill"]}"#,
            r#"{"project_id":"p1","tool":"groups","argv":["list","skill"]}"#,
        ] {
            let resp = process(&serde_json::from_str(json).unwrap(), &db, &Live).await;
            assert_eq!(resp.decision, "deny");
            assert!(resp.data.is_none());
        }
    }

    #[tokio::test]
    async fn bad_requests_are_denied() {
        let db = db().await;
        for (op, kind, payload, why) in [
            (
                "list",
                "agent",
                json!({}),
                "kind must be one of: skill, rule",
            ),
            ("nope", "skill", json!({}), "unknown op: nope"),
            (
                "create",
                "skill",
                json!({ "name": "  " }),
                "Group name cannot be empty",
            ),
            (
                "create",
                "skill",
                json!({ "name": "x", "color": "pink" }),
                "color must be one of",
            ),
            ("delete", "skill", json!({}), "group is required"),
            (
                "members",
                "rule",
                json!({ "group": "ghost" }),
                "group not found: ghost",
            ),
        ] {
            let resp = call(&db, op, kind, payload).await;
            assert_eq!(resp.decision, "deny");
            assert!(
                resp.reason.as_deref().unwrap().contains(why),
                "{op}: {:?}",
                resp.reason
            );
        }
        let resp = process(
            &serde_json::from_str(
                r#"{"project_id":"p1","run_id":"r1","tool":"groups","argv":["list"]}"#,
            )
            .unwrap(),
            &db,
            &Live,
        )
        .await;
        assert_eq!(resp.reason.as_deref(), Some("expected argv [op, kind]"));
    }

    #[tokio::test]
    async fn crud_by_name_with_partial_update() {
        let db = db().await;
        let g = ok(call(
            &db,
            "create",
            "skill",
            json!({ "name": "Backend", "description": "api", "color": "info" }),
        )
        .await);
        assert_eq!(
            (g["name"].as_str(), g["member_count"].as_i64()),
            (Some("Backend"), Some(0))
        );
        // Names identify groups, so a second "backend" is refused.
        assert_eq!(
            call(&db, "create", "skill", json!({ "name": "backend" }))
                .await
                .decision,
            "deny"
        );

        let g = ok(call(
            &db,
            "update",
            "skill",
            json!({ "group": "BACKEND", "name": "Server" }),
        )
        .await);
        assert_eq!(
            (
                g["name"].as_str(),
                g["description"].as_str(),
                g["color"].as_str()
            ),
            (Some("Server"), Some("api"), Some("info"))
        );
        let g = ok(call(
            &db,
            "update",
            "skill",
            json!({ "group": "Server", "color": null }),
        )
        .await);
        assert!(g["color"].is_null());

        assert_eq!(
            ok(call(&db, "list", "skill", json!({})).await)
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(ok(call(&db, "list", "rule", json!({})).await)
            .as_array()
            .unwrap()
            .is_empty());
        ok(call(&db, "delete", "skill", json!({ "group": "server" })).await);
        assert!(ok(call(&db, "list", "skill", json!({})).await)
            .as_array()
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn member_changes_reach_projects_running_the_group() {
        let db = db().await;
        project_with_rules(&db, "members", &["a", "b", "c"]).await;
        let g = ok(call(
            &db,
            "create",
            "rule",
            json!({ "name": "core", "items": ["a"] }),
        )
        .await);
        assert_eq!(g["members"][0]["name"], "a");
        let gid = g["group"]["id"].as_str().unwrap().to_string();
        groups::enable_group(&db, GroupKind::Rule, "p1", &gid)
            .await
            .unwrap();

        // Unknown names reject the whole change.
        let resp = call(
            &db,
            "set_members",
            "rule",
            json!({ "group": "core", "add": ["b", "zzz"] }),
        )
        .await;
        assert_eq!(resp.reason.as_deref(), Some("not found: zzz"));

        let r = ok(call(
            &db,
            "set_members",
            "rule",
            json!({ "group": "core", "add": ["b", "c"], "remove": ["a"] }),
        )
        .await);
        assert_eq!(r["outcome"]["applied"], 2);
        assert_eq!(r["group"]["member_count"], 2);
        let applied: Vec<String> =
            sqlx::query("SELECT rule_id FROM project_rules ORDER BY rule_id")
                .fetch_all(&db)
                .await
                .unwrap()
                .iter()
                .map(|r| r.get("rule_id"))
                .collect();
        assert_eq!(
            applied,
            vec!["id-b", "id-c"],
            "added applied, dropped removed"
        );

        let m = ok(call(&db, "members", "rule", json!({ "group": gid })).await);
        let names: Vec<&str> = m["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["b", "c"]);
        let holding = ok(call(&db, "list", "rule", json!({ "item": "c" })).await);
        assert_eq!(holding.as_array().unwrap().len(), 1);
        assert!(ok(call(&db, "list", "rule", json!({ "item": "a" })).await)
            .as_array()
            .unwrap()
            .is_empty());

        assert_eq!(
            call(&db, "set_members", "rule", json!({ "group": "core" }))
                .await
                .reason
                .as_deref(),
            Some("pass items, add or remove")
        );
    }
}
