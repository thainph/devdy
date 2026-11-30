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

/// Parsed documents, including one element for TOML.
#[derive(Serialize)]
pub struct StructuredResult {
    documents: Vec<Value>,
}

/// Parse a size-limited YAML or TOML file into JSON documents.
#[tauri::command]
pub async fn parse_structured(
    project_path: String,
    file_path: String,
    format: String,
    encoding: Option<String>,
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
        // Decode like the text view does (BOM, UTF-16, Shift_JIS…), or with the
        // encoding the user picked in the viewer.
        let enc = match encoding.as_deref() {
            Some(label) => super::encoding::by_label(label)
                .ok_or_else(|| format!("Unknown encoding: {label}"))?,
            None => super::encoding::detect(&bytes, false).encoding,
        };
        let decoded = super::encoding::decode(&bytes, enc);
        let text = decoded.as_str();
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

    async fn parse(input: &[u8], format: &str) -> Result<StructuredResult, String> {
        let dir = std::env::temp_dir().join(format!("devdy-structured-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("input");
        std::fs::write(&file, input).unwrap();
        let result = parse_structured(
            dir.to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
            format.into(),
            None,
        )
        .await;
        std::fs::remove_dir_all(dir).unwrap();
        result
    }

    #[tokio::test]
    async fn yaml_in_utf16_with_bom() {
        let mut input = vec![0xff, 0xfe];
        for unit in "name: 東京\n".encode_utf16() {
            input.extend(unit.to_le_bytes());
        }
        let result = parse(&input, "yaml").await.unwrap();
        assert_eq!(result.documents[0]["name"], "東京");
    }

    #[tokio::test]
    async fn yaml_multiple_documents() {
        let result = parse(b"a: 1\n---\na: 2\n", "yaml").await.unwrap();
        assert_eq!(
            result.documents,
            vec![serde_json::json!({"a": 1}), serde_json::json!({"a": 2})]
        );
    }

    #[tokio::test]
    async fn toml_document() {
        let result = parse(b"a = 1\n", "toml").await.unwrap();
        assert_eq!(result.documents, vec![serde_json::json!({"a": 1})]);
    }

    #[tokio::test]
    async fn yaml_and_toml_errors_include_location() {
        for (format, input) in [("yaml", &b"a: [\n"[..]), ("toml", &b"a = [\n"[..])] {
            let error = parse(input, format).await.err().unwrap().to_lowercase();
            assert!(
                error.contains("line") && (error.contains("column") || error.contains("col")),
                "{format}: {error}"
            );
        }
    }

    #[tokio::test]
    async fn rejects_over_size_limit() {
        assert!(parse(&vec![b' '; 10 * 1024 * 1024 + 1], "yaml")
            .await
            .err()
            .unwrap()
            .contains("10 MB"));
    }
}
