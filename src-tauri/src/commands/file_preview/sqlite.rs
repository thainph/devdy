use super::structured::checked_path;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteRow},
    Row, TypeInfo, ValueRef,
};
use std::path::Path;

/// Schema and row count for a table or view.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Schema {
    name: String,
    kind: String,
    row_count: i64,
    columns: Vec<ColumnInfo>,
    sql: Option<String>,
}

/// Declared column metadata.
#[derive(Serialize)]
pub struct ColumnInfo {
    name: String,
    r#type: String,
    pk: i64,
    notnull: bool,
}

/// A page of SQLite values and its total row count.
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
    let objects = sqlx::query(
        "SELECT name, type, sql FROM sqlite_schema \
         WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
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

/// Inspect tables and views in a read-only SQLite database.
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

/// Read a validated page of rows from a table or view.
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
    use std::path::PathBuf;

    fn path() -> PathBuf {
        std::env::temp_dir().join(format!("devdy-sqlite-{}.db", uuid::Uuid::new_v4()))
    }

    async fn fixture(path: &Path) {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        let p = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE items (id INTEGER PRIMARY KEY, data BLOB, label TEXT NOT NULL)")
            .execute(&p)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO items VALUES (1, x'0102', 'one'), (2, x'03', 'two'), (3, x'', 'three')",
        )
        .execute(&p)
        .await
        .unwrap();
        sqlx::query("CREATE VIEW item_view AS SELECT id, label FROM items")
            .execute(&p)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE \"odd\"\"name\" (\"sort\"\"key\" INTEGER)")
            .execute(&p)
            .await
            .unwrap();
        sqlx::query("INSERT INTO \"odd\"\"name\" VALUES (42)")
            .execute(&p)
            .await
            .unwrap();
        p.close().await;
    }

    #[tokio::test]
    async fn schema_reports_tables_views_and_columns() {
        let path = path();
        fixture(&path).await;
        let p = pool(&path).await.unwrap();
        let result = schema(&p).await.unwrap();
        let table = result.iter().find(|s| s.name == "items").unwrap();
        assert_eq!((table.kind.as_str(), table.row_count), ("table", 3));
        assert_eq!(
            table
                .columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["id", "data", "label"]
        );
        assert_eq!(table.columns[0].pk, 1);
        assert!(table.columns[2].notnull);
        assert_eq!(table.columns[1].r#type, "BLOB");
        assert!(table.sql.as_ref().unwrap().contains("CREATE TABLE"));
        let view = result.iter().find(|s| s.name == "item_view").unwrap();
        assert_eq!(
            (view.kind.as_str(), view.row_count, view.columns.len()),
            ("view", 3, 2)
        );
        p.close().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn rows_page_and_order_both_directions() {
        let path = path();
        fixture(&path).await;
        let p = pool(&path).await.unwrap();
        let asc = rows(&p, "items".into(), 1, 1, Some("id".into()), false)
            .await
            .unwrap();
        assert_eq!(asc.columns, ["id", "data", "label"]);
        assert_eq!(asc.total, 3);
        assert_eq!(asc.rows.len(), 1);
        assert_eq!(asc.rows[0][0], 2);
        let desc = rows(&p, "items".into(), 0, 2, Some("id".into()), true)
            .await
            .unwrap();
        assert_eq!(
            desc.rows
                .iter()
                .map(|r| r[0].as_i64().unwrap())
                .collect::<Vec<_>>(),
            [3, 2]
        );
        assert_eq!(desc.rows[1][1], "<blob 1 bytes>");
        p.close().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn validate_names_and_limit() {
        let path = path();
        fixture(&path).await;
        let p = pool(&path).await.unwrap();
        assert!(
            rows(&p, "items; DROP TABLE items".into(), 0, 1, None, false)
                .await
                .is_err()
        );
        assert!(rows(
            &p,
            "items".into(),
            0,
            1,
            Some("id DESC; DROP TABLE items".into()),
            false
        )
        .await
        .is_err());
        assert!(rows(&p, "items".into(), 0, 1001, None, false)
            .await
            .is_err());
        let result = rows(
            &p,
            "odd\"name".into(),
            0,
            1,
            Some("sort\"key".into()),
            false,
        )
        .await
        .unwrap();
        assert_eq!(result.rows[0][0], 42);
        p.close().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn long_text_has_truncated_marker() {
        let path = path();
        fixture(&path).await;
        let options = SqliteConnectOptions::new().filename(&path);
        let writer = SqlitePoolOptions::new()
            .connect_with(options)
            .await
            .unwrap();
        sqlx::query("INSERT INTO items VALUES (4, x'0102', ?)")
            .bind("é".repeat(10001))
            .execute(&writer)
            .await
            .unwrap();
        writer.close().await;
        let p = pool(&path).await.unwrap();
        let result = rows(&p, "items".into(), 3, 1, Some("id".into()), false)
            .await
            .unwrap();
        assert_eq!(result.rows[0][1], "<blob 2 bytes>");
        assert_eq!(
            result.rows[0][2],
            json!({"value": "é".repeat(10000), "truncated": true})
        );
        p.close().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn missing_database_is_not_created() {
        let path = path();
        assert!(pool(&path).await.is_err());
        assert!(sqlite_schema(
            std::env::temp_dir().to_string_lossy().into_owned(),
            path.to_string_lossy().into_owned()
        )
        .await
        .is_err());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn read_only_database_reads_uncheckpointed_wal() {
        let path = path();
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal);
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        sqlx::query("PRAGMA wal_autocheckpoint = 0")
            .execute(&writer)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE wal_items (id INTEGER)")
            .execute(&writer)
            .await
            .unwrap();
        sqlx::query("INSERT INTO wal_items VALUES (17)")
            .execute(&writer)
            .await
            .unwrap();
        assert!(path.with_extension("db-wal").exists());
        let reader = pool(&path).await.unwrap();
        let result = rows(&reader, "wal_items".into(), 0, 10, None, false)
            .await
            .unwrap();
        assert_eq!(result.rows[0][0], 17);
        assert!(sqlx::query("INSERT INTO wal_items VALUES (18)")
            .execute(&reader)
            .await
            .is_err());
        reader.close().await;
        writer.close().await;
        std::fs::remove_file(path).unwrap();
    }
}
