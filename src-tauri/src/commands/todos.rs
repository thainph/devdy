use crate::db::Db;
use crate::focus::{self, source};
use crate::item_links::{self, ItemKind};
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::Row;
use tauri::{AppHandle, State};
use uuid::Uuid;

/// A todo. `position` orders the quick list (ascending: lower value sits
/// higher). Drag-and-drop reorder rewrites positions.
///
/// `project_id` is the capture context (nullable, unenforced). Sessions (runs)
/// are linked through `todo_runs` (see `item_links`); `linked_run_count`
/// counts those whose run still exists. `due_date` is a local calendar date
/// `YYYY-MM-DD`, `due_time` an optional local `HH:MM` on it. The Focus fields
/// are described in docs/focus-board-spec.md §5.1; `done` / `completed_at`
/// always change together, and `status` only carries `todo|doing|waiting`.
#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct Todo {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub position: i64,
    pub created_at: String,
    pub project_id: Option<String>,
    pub due_date: Option<String>,
    pub due_time: Option<String>,
    pub priority: i64,
    pub estimate_min: Option<i64>,
    pub estimate_source: Option<String>,
    pub status: String,
    pub snoozed_until: Option<String>,
    pub remind_at: Option<String>,
    pub source_type: Option<String>,
    pub source_ref: Option<String>,
    pub source_url: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub actual_min: Option<i64>,
    pub ai_plan: Option<String>,
    pub ai_analyzed_at: Option<String>,
    pub updated_at: Option<String>,
    pub linked_run_count: i64,
}

const TODO_COLS: &str =
    "t.id, t.text, t.done, t.position, t.created_at, t.project_id, t.due_date, \
     t.due_time, t.priority, t.estimate_min, t.estimate_source, t.status, t.snoozed_until, \
     t.remind_at, t.source_type, t.source_ref, t.source_url, t.started_at, t.completed_at, \
     t.actual_min, t.ai_plan, t.ai_analyzed_at, t.updated_at";

fn row_to_todo(row: &sqlx::sqlite::SqliteRow) -> Todo {
    Todo {
        id: row.get("id"),
        text: row.get("text"),
        done: row.get("done"),
        position: row.get("position"),
        created_at: row.get("created_at"),
        project_id: row.get("project_id"),
        due_date: row.get("due_date"),
        due_time: row.get("due_time"),
        priority: row.get("priority"),
        estimate_min: row.get("estimate_min"),
        estimate_source: row.get("estimate_source"),
        status: row.get("status"),
        snoozed_until: row.get("snoozed_until"),
        remind_at: row.get("remind_at"),
        source_type: row.get("source_type"),
        source_ref: row.get("source_ref"),
        source_url: row.get("source_url"),
        started_at: row.get("started_at"),
        completed_at: row.get("completed_at"),
        actual_min: row.get("actual_min"),
        ai_plan: row.get("ai_plan"),
        ai_analyzed_at: row.get("ai_analyzed_at"),
        updated_at: row.get("updated_at"),
        linked_run_count: row.get("linked_run_count"),
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Every todo, quick-list order.
pub async fn load_todos(db: &Db) -> Result<Vec<Todo>, String> {
    let rows = sqlx::query(&format!(
        "SELECT {TODO_COLS}, {} FROM todos t ORDER BY t.position ASC, t.created_at DESC",
        item_links::linked_count_sql(ItemKind::Todo, "t")
    ))
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(row_to_todo).collect())
}

/// Undone todos only, without the linked_run_count subquery. Used by the
/// reminder scheduler which does not display done rows or link counts.
pub async fn load_todos_undone(db: &Db) -> Result<Vec<Todo>, String> {
    let rows = sqlx::query(&format!(
        "SELECT {TODO_COLS}, 0 AS linked_run_count FROM todos t \
         WHERE t.done = 0 ORDER BY t.position ASC, t.created_at DESC",
    ))
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(row_to_todo).collect())
}

pub async fn get_todo<'e, E: sqlx::SqliteExecutor<'e>>(db: E, id: &str) -> Result<Todo, String> {
    let row = sqlx::query(&format!(
        "SELECT {TODO_COLS}, {} FROM todos t WHERE t.id = ?",
        item_links::linked_count_sql(ItemKind::Todo, "t")
    ))
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("todo not found: {id}"))?;
    Ok(row_to_todo(&row))
}

#[tauri::command]
pub async fn list_todos(db: State<'_, Db>) -> Result<Vec<Todo>, String> {
    load_todos(db.inner()).await
}

/// Fields of a new todo. Shared by the `add_todo` command and Remote Control.
#[derive(Debug, Default, Clone)]
pub struct NewTodo {
    pub text: String,
    pub project_id: Option<String>,
    pub run_id: Option<String>,
    pub due_date: Option<String>,
    pub due_time: Option<String>,
    pub priority: Option<i64>,
    pub estimate_min: Option<i64>,
    pub source_url: Option<String>,
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn add_todo(
    app: AppHandle,
    db: State<'_, Db>,
    text: String,
    project_id: Option<String>,
    run_id: Option<String>,
    due_date: Option<String>,
    due_time: Option<String>,
    priority: Option<i64>,
    estimate_min: Option<i64>,
    source_url: Option<String>,
) -> Result<Todo, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let input = NewTodo {
        text,
        project_id,
        run_id,
        due_date,
        due_time,
        priority,
        estimate_min,
        source_url,
    };
    add_todo_inner(&app, db.inner(), input).await
}

/// Validate and insert a todo at the top of the list, then emit the change.
pub async fn add_todo_inner(app: &AppHandle, db: &Db, input: NewTodo) -> Result<Todo, String> {
    let NewTodo {
        text,
        project_id,
        run_id,
        due_date,
        due_time,
        priority,
        estimate_min,
        source_url,
    } = input;
    let text = focus::validate::text(&text)?;
    let due_date = focus::validate::due_date(due_date.as_deref())?;
    let due_time = focus::validate::due_time(due_time.as_deref())?;
    if due_time.is_some() && due_date.is_none() {
        return Err("due_time needs a due_date".into());
    }
    let priority = focus::validate::priority(priority.unwrap_or(2))?;
    let estimate_min = estimate_min.map(focus::validate::estimate).transpose()?;
    let source = match source_url.as_deref() {
        Some(u) => source::normalize(u)?,
        None => None,
    };
    let id = Uuid::new_v4().to_string();
    let created_at = now();
    // New todos go to the top by taking a position below the current minimum.
    let min_pos: Option<i64> = sqlx::query("SELECT MIN(position) AS min_pos FROM todos")
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?
        .get("min_pos");
    let position = min_pos.unwrap_or(0) - 1;

    sqlx::query(
        "INSERT INTO todos (id, text, done, position, created_at, project_id, due_date, due_time, \
         priority, estimate_min, estimate_source, status, source_type, source_ref, source_url, \
         updated_at) VALUES (?, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?, 'todo', ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&text)
    .bind(position)
    .bind(&created_at)
    .bind(&project_id)
    .bind(&due_date)
    .bind(&due_time)
    .bind(priority)
    .bind(estimate_min)
    .bind(estimate_min.map(|_| "user"))
    .bind(source.as_ref().map(|s| s.source_type))
    .bind(source.as_ref().and_then(|s| s.source_ref.clone()))
    .bind(source.as_ref().map(|s| s.source_url.clone()))
    .bind(&created_at)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    // The run it was captured from becomes a `captured` session link (a
    // project-less capture takes the run's project with it).
    item_links::link_captured(db, ItemKind::Todo, &id, run_id.as_deref()).await;
    let todo = get_todo(db, &id).await?;
    focus::emit_todos_changed(app);
    Ok(todo)
}

/// Link or unlink a todo from a project. Pass `None` to clear the link. Session
/// links are independent of it (a session may live in another project). A todo
/// being worked on (a session running on it, or in a live todo batch) can't
/// move: its workers run in its current project (`todo_busy: …`).
#[tauri::command]
pub async fn set_todo_project(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
    project_id: Option<String>,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    set_todo_project_inner(db.inner(), &id, project_id.as_deref()).await?;
    focus::emit_todos_changed(&app);
    Ok(())
}

/// SQL (todo id = `?1`): a session is working on the todo right now. Such a
/// todo can't move to another project (`set_todo_project`, and the MCP
/// `todos_set_project` mirrors it): its session runs in the current one.
pub const TODO_BUSY_SQL: &str = "EXISTS (
            SELECT 1 FROM todo_runs ir JOIN runs r ON r.id = ir.run_id
            WHERE ir.todo_id = ?1 AND ir.source = 'created_from_item' AND r.status IN ('running', 'fetched')
         )";

pub async fn set_todo_project_inner(
    db: &Db,
    id: &str,
    project_id: Option<&str>,
) -> Result<(), String> {
    // One statement: the busy check and the move can't be split by a worker start.
    let sql = format!(
        "UPDATE todos SET project_id = ?2, updated_at = ?3
         WHERE id = ?1 AND (project_id IS ?2 OR NOT ({}))",
        TODO_BUSY_SQL
    );
    let moved = sqlx::query(&sql)
        .bind(id)
        .bind(project_id)
        .bind(now())
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
    if moved == 0 {
        get_todo(db, id).await?;
        return Err("todo_busy: this todo is being worked on — stop its session / batch before moving it to another project".into());
    }
    Ok(())
}

/// Set or clear (`None`) a todo's deadline, a `YYYY-MM-DD` date. Clearing it
/// clears the due time too.
#[tauri::command]
pub async fn set_todo_due_date(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
    due_date: Option<String>,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    let due_date = focus::validate::due_date(due_date.as_deref())?;
    sqlx::query(
        "UPDATE todos SET due_date = ?, due_time = CASE WHEN ? IS NULL THEN NULL ELSE due_time END, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&due_date)
    .bind(&due_date)
    .bind(now())
    .bind(&id)
    .execute(db.inner())
    .await
    .map_err(|e| e.to_string())?;
    focus::emit_todos_changed(&app);
    Ok(())
}

/// Flip `done`; `completed_at` follows it, and un-doing returns to `todo`.
#[tauri::command]
pub async fn toggle_todo(app: AppHandle, db: State<'_, Db>, id: String) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    toggle_todo_inner(&app, db.inner(), &id).await
}

pub async fn toggle_todo_inner(app: &AppHandle, db: &Db, id: &str) -> Result<(), String> {
    let now = now();
    sqlx::query(
        "UPDATE todos SET done = 1 - done, \
         completed_at = CASE WHEN done = 0 THEN ? ELSE NULL END, \
         status = CASE WHEN done = 1 THEN 'todo' ELSE status END, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    focus::emit_todos_changed(app);
    Ok(())
}

#[tauri::command]
pub async fn update_todo(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
    text: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    let text = focus::validate::text(&text)?;
    sqlx::query("UPDATE todos SET text = ?, updated_at = ? WHERE id = ?")
        .bind(&text)
        .bind(now())
        .bind(&id)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    focus::emit_todos_changed(&app);
    Ok(())
}

/// Partial update (spec §6.1). `patch` keys (snake_case): `text, project_id,
/// due_date, due_time, priority, estimate_min, estimate_source, status,
/// snoozed_until, remind_at, ai_plan, actual_min, done`; a missing key leaves
/// the field alone, `null` clears it. Returns the updated todo.
#[tauri::command]
pub async fn update_todo_fields(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
    patch: Map<String, Value>,
) -> Result<Todo, String> {
    let _sync = crate::sync_freeze::shared().await?;
    update_todo_fields_inner(&app, db.inner(), &id, &patch).await
}

pub async fn update_todo_fields_inner(
    app: &AppHandle,
    db: &Db,
    id: &str,
    patch: &Map<String, Value>,
) -> Result<Todo, String> {
    // Read, patch and write under the write lock, and only the columns the
    // patch touches: a concurrent writer (an AI plan landing, the MCP sidecar)
    // keeps its own columns.
    let mut tx = db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|e| e.to_string())?;
    let current = get_todo(&mut *tx, id).await?;
    let t = apply_patch(&current, patch, &now())?;
    let cols = written_columns(&current, &t, patch);
    let sets: Vec<String> = cols.iter().map(|c| format!("{c} = ?")).collect();
    let sql = format!("UPDATE todos SET {} WHERE id = ?", sets.join(", "));
    let mut q = sqlx::query(&sql);
    for c in &cols {
        q = match *c {
            "text" => q.bind(t.text.clone()),
            "project_id" => q.bind(t.project_id.clone()),
            "due_date" => q.bind(t.due_date.clone()),
            "due_time" => q.bind(t.due_time.clone()),
            "priority" => q.bind(t.priority),
            "estimate_min" => q.bind(t.estimate_min),
            "estimate_source" => q.bind(t.estimate_source.clone()),
            "status" => q.bind(t.status.clone()),
            "snoozed_until" => q.bind(t.snoozed_until.clone()),
            "remind_at" => q.bind(t.remind_at.clone()),
            "ai_plan" => q.bind(t.ai_plan.clone()),
            "actual_min" => q.bind(t.actual_min),
            "done" => q.bind(t.done),
            "started_at" => q.bind(t.started_at.clone()),
            "completed_at" => q.bind(t.completed_at.clone()),
            "updated_at" => q.bind(t.updated_at.clone()),
            other => unreachable!("column {other}"),
        };
    }
    q.bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    focus::emit_todos_changed(app);
    Ok(t)
}

/// Columns `update_todo_fields` writes for `patch`: the patched ones plus
/// what they drag along (`estimate_source`, a cleared `due_time`,
/// `completed_at` / `status` on (un)done, `started_at` on doing) and
/// `updated_at`.
pub fn written_columns(cur: &Todo, new: &Todo, patch: &Map<String, Value>) -> Vec<&'static str> {
    let mut cols: Vec<&'static str> = PATCH_KEYS
        .iter()
        .copied()
        .filter(|k| patch.contains_key(*k))
        .collect();
    let mut add = |c: &'static str, when: bool| {
        if when && !cols.contains(&c) {
            cols.push(c);
        }
    };
    add(
        "estimate_source",
        new.estimate_source != cur.estimate_source,
    );
    add("due_time", new.due_time != cur.due_time);
    add("completed_at", new.completed_at != cur.completed_at);
    add("status", new.status != cur.status);
    add("started_at", new.started_at != cur.started_at);
    add("updated_at", true);
    cols
}

pub const PATCH_KEYS: [&str; 13] = [
    "text",
    "project_id",
    "due_date",
    "due_time",
    "priority",
    "estimate_min",
    "estimate_source",
    "status",
    "snoozed_until",
    "remind_at",
    "ai_plan",
    "actual_min",
    "done",
];

fn opt_str(key: &str, v: &Value) -> Result<Option<String>, String> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(format!("{key} must be a string or null")),
    }
}

fn opt_int(key: &str, v: &Value) -> Result<Option<i64>, String> {
    match v {
        Value::Null => Ok(None),
        v => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be an integer or null")),
    }
}

/// `patch` applied to `cur` (pure; `now` is RFC3339), validated per BR-01.
pub fn apply_patch(cur: &Todo, patch: &Map<String, Value>, now: &str) -> Result<Todo, String> {
    use focus::validate as v;
    if let Some(k) = patch.keys().find(|k| !PATCH_KEYS.contains(&k.as_str())) {
        return Err(format!("unknown field: {k}"));
    }
    let mut t = cur.clone();
    for (key, val) in patch {
        match key.as_str() {
            "text" => {
                let s = opt_str(key, val)?.ok_or("text is required")?;
                t.text = v::text(&s)?;
            }
            "project_id" => {
                t.project_id = opt_str(key, val)?.filter(|s| !s.trim().is_empty());
            }
            "due_date" => {
                t.due_date = v::due_date(opt_str(key, val)?.as_deref())?;
                if t.due_date.is_none() && !patch.contains_key("due_time") {
                    t.due_time = None;
                }
            }
            "due_time" => t.due_time = v::due_time(opt_str(key, val)?.as_deref())?,
            "priority" => t.priority = v::priority(opt_int(key, val)?.unwrap_or(2))?,
            "estimate_min" => {
                t.estimate_min = opt_int(key, val)?.map(v::estimate).transpose()?;
                if !patch.contains_key("estimate_source") {
                    t.estimate_source = t.estimate_min.map(|_| "user".to_string());
                }
            }
            "estimate_source" => {
                t.estimate_source = opt_str(key, val)?;
                if let Some(s) = t.estimate_source.as_deref() {
                    if s != "user" && s != "ai" {
                        return Err("estimate_source must be user or ai".into());
                    }
                }
            }
            "status" => {
                t.status = v::status(opt_str(key, val)?.as_deref().unwrap_or("todo"))?;
            }
            "snoozed_until" => t.snoozed_until = v::instant(key, opt_str(key, val)?.as_deref())?,
            "remind_at" => t.remind_at = v::instant(key, opt_str(key, val)?.as_deref())?,
            "ai_plan" => t.ai_plan = opt_str(key, val)?.filter(|s| !s.trim().is_empty()),
            "actual_min" => t.actual_min = opt_int(key, val)?.map(v::actual).transpose()?,
            "done" => {
                t.done = val.as_bool().ok_or("done must be a boolean")?;
            }
            _ => unreachable!(),
        }
    }
    if t.due_time.is_some() && t.due_date.is_none() {
        return Err("due_time needs a due_date".into());
    }
    if t.done != cur.done {
        if t.done {
            t.completed_at = Some(now.to_string());
        } else {
            t.completed_at = None;
            if !patch.contains_key("status") {
                t.status = "todo".into();
            }
        }
    }
    if t.status == "doing" && t.started_at.is_none() {
        t.started_at = Some(now.to_string());
    }
    t.updated_at = Some(now.to_string());
    Ok(t)
}

#[tauri::command]
pub async fn delete_todo(app: AppHandle, db: State<'_, Db>, id: String) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    delete_todo_inner(&app, db.inner(), &id).await
}

pub async fn delete_todo_inner(app: &AppHandle, db: &Db, id: &str) -> Result<(), String> {
    item_links::delete_for_items(db, ItemKind::Todo, id)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("DELETE FROM todos WHERE id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    focus::emit_todos_changed(app);
    Ok(())
}

/// Bulk-delete todos by id in a single transaction, so a failure mid-way rolls
/// back the whole batch instead of leaving a partial deletion.
#[tauri::command]
pub async fn delete_todos(
    app: AppHandle,
    db: State<'_, Db>,
    ids: Vec<String>,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    delete_todos_inner(db.inner(), &ids).await?;
    focus::emit_todos_changed(&app);
    Ok(())
}

/// Delete todos `ids` (and their item links) in one transaction; the caller emits the change.
pub async fn delete_todos_inner(db: &Db, ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    for id in ids {
        item_links::delete_for_items(&mut *tx, ItemKind::Todo, id)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM todos WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn clear_completed_todos(app: AppHandle, db: State<'_, Db>) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    sqlx::query("DELETE FROM todo_runs WHERE todo_id IN (SELECT id FROM todos WHERE done = 1)")
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("DELETE FROM todos WHERE done = 1")
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    focus::emit_todos_changed(&app);
    Ok(())
}

/// Persist a new order. The frontend sends the full list of ids top-to-bottom;
/// each row's position becomes its index, so the ordering is stable regardless
/// of prior position values. Done in one transaction to avoid partial reorders.
#[tauri::command]
pub async fn reorder_todos(
    app: AppHandle,
    db: State<'_, Db>,
    ids: Vec<String>,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    let mut tx = db.inner().begin().await.map_err(|e| e.to_string())?;
    for (index, id) in ids.iter().enumerate() {
        sqlx::query("UPDATE todos SET position = ? WHERE id = ?")
            .bind(index as i64)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    focus::emit_todos_changed(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: &str = "2026-10-28T04:00:00+00:00";

    fn todo() -> Todo {
        Todo {
            id: "t1".into(),
            text: "Fix CSV".into(),
            done: false,
            position: 0,
            created_at: "2026-10-27T00:00:00+00:00".into(),
            project_id: Some("p1".into()),
            due_date: Some("2026-10-30".into()),
            due_time: Some("15:00".into()),
            priority: 2,
            estimate_min: None,
            estimate_source: None,
            status: "todo".into(),
            snoozed_until: None,
            remind_at: None,
            source_type: None,
            source_ref: None,
            source_url: None,
            started_at: None,
            completed_at: None,
            actual_min: None,
            ai_plan: None,
            ai_analyzed_at: None,
            updated_at: None,
            linked_run_count: 0,
        }
    }

    fn patch(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn absent_keys_are_untouched_and_null_clears() {
        let t = apply_patch(&todo(), &patch(json!({ "project_id": null })), NOW).unwrap();
        assert_eq!(t.project_id, None);
        assert_eq!(t.due_time.as_deref(), Some("15:00"));
        assert_eq!(t.updated_at.as_deref(), Some(NOW));
        // Clearing the date drops the time with it.
        let t = apply_patch(&todo(), &patch(json!({ "due_date": null })), NOW).unwrap();
        assert_eq!((t.due_date, t.due_time), (None, None));
        let t = apply_patch(&todo(), &patch(json!({ "priority": null })), NOW).unwrap();
        assert_eq!(t.priority, 2);
    }

    #[test]
    fn br01_validation() {
        let bad = |p: Value| apply_patch(&todo(), &patch(p), NOW).unwrap_err();
        assert!(bad(json!({ "text": "  " })).contains("text"));
        assert!(bad(json!({ "text": null })).contains("text"));
        assert!(bad(json!({ "priority": 4 })).contains("priority"));
        assert!(bad(json!({ "estimate_min": 4 })).contains("estimate"));
        assert!(bad(json!({ "estimate_min": 2401 })).contains("estimate"));
        assert!(bad(json!({ "status": "done" })).contains("status"));
        assert!(bad(json!({ "due_time": "25:00" })).contains("due_time"));
        assert!(bad(json!({ "due_time": "9:00" })).contains("due_time"));
        assert!(bad(json!({ "due_date": null, "due_time": "09:00" })).contains("due_date"));
        assert!(bad(json!({ "due_date": "30/10/2026" })).contains("due date"));
        assert!(bad(json!({ "snoozed_until": "tomorrow" })).contains("snoozed_until"));
        assert!(bad(json!({ "estimate_source": "guess" })).contains("estimate_source"));
        assert!(bad(json!({ "done": "yes" })).contains("done"));
        assert!(bad(json!({ "colour": "red" })).contains("unknown field"));
        // Long text is kept whole.
        let long = "x".repeat(800);
        assert_eq!(
            apply_patch(&todo(), &patch(json!({ "text": long })), NOW)
                .unwrap()
                .text
                .len(),
            800
        );
    }

    #[test]
    fn estimate_source_follows_estimate() {
        let t = apply_patch(&todo(), &patch(json!({ "estimate_min": 90 })), NOW).unwrap();
        assert_eq!(
            (t.estimate_min, t.estimate_source.as_deref()),
            (Some(90), Some("user"))
        );
        let t = apply_patch(
            &t,
            &patch(json!({ "estimate_min": 120, "estimate_source": "ai" })),
            NOW,
        )
        .unwrap();
        assert_eq!(t.estimate_source.as_deref(), Some("ai"));
        let t = apply_patch(&t, &patch(json!({ "estimate_min": null })), NOW).unwrap();
        assert_eq!((t.estimate_min, t.estimate_source), (None, None));
    }

    #[test]
    fn status_and_done_timestamps() {
        let t = apply_patch(&todo(), &patch(json!({ "status": "doing" })), NOW).unwrap();
        assert_eq!(t.started_at.as_deref(), Some(NOW));
        // started_at is kept on a later start.
        let t2 = apply_patch(
            &t,
            &patch(json!({ "status": "doing" })),
            "2026-10-29T00:00:00Z",
        )
        .unwrap();
        assert_eq!(t2.started_at.as_deref(), Some(NOW));
        let done = apply_patch(&t, &patch(json!({ "done": true, "actual_min": 45 })), NOW).unwrap();
        assert!(done.done);
        assert_eq!(
            (done.completed_at.as_deref(), done.actual_min),
            (Some(NOW), Some(45))
        );
        assert_eq!(done.status, "doing");
        // Marking done again keeps the first completion time.
        let again = apply_patch(
            &done,
            &patch(json!({ "done": true })),
            "2026-10-29T00:00:00Z",
        )
        .unwrap();
        assert_eq!(again.completed_at.as_deref(), Some(NOW));
        let undone = apply_patch(&done, &patch(json!({ "done": false })), NOW).unwrap();
        assert_eq!(
            (undone.done, undone.completed_at, undone.status.as_str()),
            (false, None, "todo")
        );
        let snoozed = apply_patch(
            &todo(),
            &patch(json!({ "snoozed_until": "2026-10-28T14:00:00+07:00", "status": "waiting" })),
            NOW,
        )
        .unwrap();
        assert_eq!(
            snoozed.snoozed_until.as_deref(),
            Some("2026-10-28T14:00:00+07:00")
        );
        assert_eq!(snoozed.status, "waiting");
    }

    #[test]
    fn only_patched_and_derived_columns_are_written() {
        let cols = |p: Value| {
            let p = patch(p);
            let cur = todo();
            let new = apply_patch(&cur, &p, NOW).unwrap();
            written_columns(&cur, &new, &p)
        };
        assert_eq!(
            cols(json!({ "priority": 1 })),
            vec!["priority", "updated_at"]
        );
        assert_eq!(
            cols(json!({ "ai_plan": "x" })),
            vec!["ai_plan", "updated_at"]
        );
        assert_eq!(
            cols(json!({ "estimate_min": 30 })),
            vec!["estimate_min", "estimate_source", "updated_at"]
        );
        assert_eq!(
            cols(json!({ "due_date": null })),
            vec!["due_date", "due_time", "updated_at"]
        );
        assert_eq!(
            cols(json!({ "status": "doing" })),
            vec!["status", "started_at", "updated_at"]
        );
        assert_eq!(
            cols(json!({ "done": true })),
            vec!["done", "completed_at", "updated_at"]
        );
    }

    #[tokio::test]
    async fn a_patch_keeps_a_concurrent_writers_columns() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        sqlx::query("INSERT INTO todos (id, text, done, position, created_at) VALUES ('t1', 'x', 0, 0, 'c')")
            .execute(&db)
            .await
            .unwrap();
        // The drawer read the todo before an AI plan landed...
        let stale = get_todo(&db, "t1").await.unwrap();
        sqlx::query("UPDATE todos SET ai_plan = 'plan' WHERE id = 't1'")
            .execute(&db)
            .await
            .unwrap();
        // ...and saves only its priority: written columns come from the patch.
        let p = patch(json!({ "priority": 3 }));
        let new = apply_patch(&stale, &p, NOW).unwrap();
        assert_eq!(
            written_columns(&stale, &new, &p),
            vec!["priority", "updated_at"]
        );
        assert_eq!(
            get_todo(&db, "t1").await.unwrap().ai_plan.as_deref(),
            Some("plan")
        );
    }
}
