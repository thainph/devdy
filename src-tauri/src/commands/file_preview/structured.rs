use serde::Serialize;
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

pub(crate) fn checked_path(project: &str, file: &str) -> Result<PathBuf, String> {
    let root = Path::new(project)
        .canonicalize()
        .map_err(|e| format!("invalid project path: {e}"))?;
    let path = Path::new(file);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let path = path
        .canonicalize()
        .map_err(|e| format!("invalid file path: {e}"))?;
    if !crate::commands::files::preview_allows(&root, &path) || !path.is_file() {
        return Err("Refusing to read a file outside the allowed paths or a non-file".into());
    }
    Ok(path)
}

#[derive(Serialize)]
pub struct StructuredResult {
    documents: Vec<Value>,
}

#[tauri::command]
pub async fn parse_structured(
    project_path: String,
    file_path: String,
    format: String,
) -> Result<StructuredResult, String> {
    tokio::task::spawn_blocking(move || {
        let path = checked_path(&project_path, &file_path)?;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(|e| e.to_string())?
            .take(10 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 10 * 1024 * 1024 {
            return Err("File exceeds 10 MB".into());
        }
        let text = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
        let documents = match format.as_str() {
            "yaml" => serde_yaml::Deserializer::from_str(text)
                .map(|doc| {
                    use serde::Deserialize;
                    let value = serde_yaml::Value::deserialize(doc).map_err(|e| e.to_string())?;
                    serde_json::to_value(value).map_err(|e| e.to_string())
                })
                .collect::<Result<Vec<_>, String>>()?,
            "toml" => {
                let value: toml::Value =
                    toml::from_str(text).map_err(|e: toml::de::Error| e.to_string())?;
                vec![serde_json::to_value(value).map_err(|e| e.to_string())?]
            }
            _ => return Err("Unsupported structured format".into()),
        };
        Ok(StructuredResult { documents })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn parse_formats_and_errors() {
        let dir = std::env::temp_dir().join(format!("devdy-structured-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("input");
        std::fs::write(&file, "a: 1\n---\na: 2\n").unwrap();
        let parse = |format: &str| {
            parse_structured(
                dir.to_string_lossy().into_owned(),
                file.to_string_lossy().into_owned(),
                format.into(),
            )
        };
        assert_eq!(parse("yaml").await.unwrap().documents.len(), 2);
        std::fs::write(&file, "a = 1\n").unwrap();
        assert_eq!(parse("toml").await.unwrap().documents[0]["a"], 1);
        std::fs::write(&file, "a: [\n").unwrap();
        assert!(parse("yaml").await.err().unwrap().contains("line"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
