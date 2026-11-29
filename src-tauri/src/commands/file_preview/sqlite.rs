use super::structured::checked_path;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteRow},
    Row, TypeInfo, ValueRef,
};
use std::path::Path;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Schema {
    name: String,
    kind: String,
    row_count: i64,
    columns: Vec<ColumnInfo>,
    sql: Option<String>,
}
#[derive(Serialize)]
pub struct ColumnInfo {
    name: String,
    r#type: String,
    pk: i64,
    notnull: bool,
}
#[derive(Serialize)]
pub struct Rows {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    total: i64,
}
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
async fn pool(path: &Path) -> Result<sqlx::SqlitePool, String> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false);
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(|e| e.to_string())
}
async fn schema(pool: &sqlx::SqlitePool) -> Result<Vec<Schema>, String> {
    let objects = sqlx::query("SELECT name, type, sql FROM sqlite_schema WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name").fetch_all(pool).await.map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for object in objects {
        let name: String = object.try_get(0).map_err(|e| e.to_string())?;
        let kind: String = object.try_get(1).map_err(|e| e.to_string())?;
        let sql: Option<String> = object.try_get(2).map_err(|e| e.to_string())?;
        let cols = sqlx::query(&format!("PRAGMA table_info({})", quote(&name)))
            .fetch_all(pool)
            .await
            .map_err(|e| e.to_string())?;
        let mut columns = Vec::new();
        for col in cols {
            columns.push(ColumnInfo {
                name: col.try_get("name").map_err(|e| e.to_string())?,
                r#type: col.try_get("type").map_err(|e| e.to_string())?,
                pk: col.try_get("pk").map_err(|e| e.to_string())?,
                notnull: col
                    .try_get::<i64, _>("notnull")
                    .map_err(|e| e.to_string())?
                    != 0,
            });
        }
        let row_count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", quote(&name)))
            .fetch_one(pool)
            .await
            .map_err(|e| e.to_string())?;
        out.push(Schema {
            name,
            kind,
            row_count,
            columns,
            sql,
        });
    }
    Ok(out)
}
fn cell(row: &SqliteRow, index: usize) -> Result<Value, String> {
    let raw = row.try_get_raw(index).map_err(|e| e.to_string())?;
    if raw.is_null() {
        return Ok(Value::Null);
    }
    match raw.type_info().name() {
        "INTEGER" | "INT" | "BOOLEAN" => Ok(json!(row
            .try_get::<i64, _>(index)
            .map_err(|e| e.to_string())?)),
        "REAL" | "FLOAT" | "DOUBLE" => Ok(json!(row
            .try_get::<f64, _>(index)
            .map_err(|e| e.to_string())?)),
        "BLOB" => Ok(json!(format!(
            "<blob {} bytes>",
            row.try_get::<Vec<u8>, _>(index)
                .map_err(|e| e.to_string())?
                .len()
        ))),
        _ => {
            let text: String = row.try_get(index).map_err(|e| e.to_string())?;
            let mut chars = text.chars();
            let prefix: String = chars.by_ref().take(10_000).collect();
            if chars.next().is_some() {
                Ok(json!({"value": prefix, "truncated": true}))
            } else {
                Ok(json!(text))
            }
        }
    }
}
async fn rows(
    pool: &sqlx::SqlitePool,
    table: String,
    offset: u64,
    limit: u64,
    order_by: Option<String>,
    desc: bool,
) -> Result<Rows, String> {
    if limit > 1000 {
        return Err("Limit exceeds 1000".into());
    }
    let schemas = schema(pool).await?;
    let object = schemas
        .iter()
        .find(|s| s.name == table)
        .ok_or("Invalid table name")?;
    if let Some(ref col) = order_by {
        if !object.columns.iter().any(|c| &c.name == col) {
            return Err("Invalid order column".into());
        }
    }
    let order = order_by
        .map(|c| {
            format!(
                " ORDER BY {} {}",
                quote(&c),
                if desc { "DESC" } else { "ASC" }
            )
        })
        .unwrap_or_default();
    let query = format!("SELECT * FROM {}{} LIMIT ? OFFSET ?", quote(&table), order);
    let fetched = sqlx::query(&query)
        .bind(limit as i64)
        .bind(i64::try_from(offset).map_err(|_| "Offset is too large")?)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    let columns = object.columns.iter().map(|c| c.name.clone()).collect();
    let mut output = Vec::new();
    for row in fetched {
        output.push(
            (0..row.columns().len())
                .map(|i| cell(&row, i))
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    Ok(Rows {
        columns,
        rows: output,
        total: object.row_count,
    })
}
#[tauri::command]
pub async fn sqlite_schema(project_path: String, file_path: String) -> Result<Vec<Schema>, String> {
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let path = checked_path(&project_path, &file_path)?;
        handle.block_on(async {
            let p = pool(&path).await?;
            let result = schema(&p).await;
            p.close().await;
            result
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
/// Text longer than 10,000 characters is represented as {"value": "...", "truncated": true}.
#[tauri::command]
pub async fn sqlite_rows(
    project_path: String,
    file_path: String,
    table: String,
    offset: u64,
    limit: u64,
    order_by: Option<String>,
    desc: bool,
) -> Result<Rows, String> {
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let path = checked_path(&project_path, &file_path)?;
        handle.block_on(async {
            let p = pool(&path).await?;
            let result = rows(&p, table, offset, limit, order_by, desc).await;
            p.close().await;
            result
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn schema_rows_and_validation() {
        let path = std::env::temp_dir().join(format!("devdy-sqlite-{}.db", uuid::Uuid::new_v4()));
        let opts = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let p = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE items (id INTEGER PRIMARY KEY, data BLOB)")
            .execute(&p)
            .await
            .unwrap();
        sqlx::query("INSERT INTO items VALUES (1, x'0102'), (2, x'03')")
            .execute(&p)
            .await
            .unwrap();
        p.close().await;
        let p = pool(&path).await.unwrap();
        let s = schema(&p).await.unwrap();
        assert_eq!(s[0].row_count, 2);
        assert_eq!(s[0].columns.len(), 2);
        let r = rows(&p, "items".into(), 0, 1, Some("id".into()), true)
            .await
            .unwrap();
        assert_eq!(r.rows[0][0], 2);
        assert_eq!(r.rows[0][1], "<blob 1 bytes>");
        assert_eq!(r.total, 2);
        assert!(
            rows(&p, "items; DROP TABLE items".into(), 0, 1, None, false)
                .await
                .is_err()
        );
        assert!(rows(&p, "items".into(), 0, 1001, None, false)
            .await
            .is_err());
        p.close().await;
        std::fs::remove_file(path).unwrap();
    }
}
