//! Instantiation of prefabs exported by unity-parse (`out/prefabs/*.json`).
//!
//! Each prefab export is NDJSON: one document per line as
//! `{"path","class","file_id","line","name","guid","data":{"":{Class:{...}}}}`.
//! Rows are converted into `ksp_assets::unity::Document` form so the prefab can
//! be merged into a live scene. This is the *fact* of the prefab: it comes from
//! the exported Assets data, not from an invented recipe.

use crate::exported::{class_id_for, json_to_yaml};
use crate::unity::Document;
use std::path::PathBuf;

/// Raw serialized form of one exported prefab document (one NDJSON line).
#[derive(Debug, serde::Deserialize)]
struct ExportedDoc {
    class: String,
    file_id: i64,
    #[serde(default)]
    guid: Option<String>,
    data: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Debug)]
pub struct PrefabLoad {
    pub guid: String,
    pub documents: Vec<Document>,
    pub root_transform_file_id: i64,
}

/// Collect `Assets/...prefab` paths that exist on disk.
pub fn gather_prefab_paths(root: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_prefabs(root, &mut out);
    out
}

fn collect_prefabs(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Never touch forbidden folders.
            if path
                .file_name()
                .map(|n| n.to_string_lossy().contains("do not use"))
                == Some(true)
            {
                continue;
            }
            collect_prefabs(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("prefab"))
        {
            out.push(path);
        }
    }
}

/// Load a prefab from its exported JSON in `out/prefabs/<name>.json` — the
/// file produced by `unity-parse` on the .prefab asset.
pub fn load_exported_prefab(path: &std::path::Path) -> Result<PrefabLoad, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("prefab export read {}: {e}", path.display()))?;
    let mut documents = Vec::new();
    let mut guid = String::new();
    let mut root_transform = None;

    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let doc: ExportedDoc = serde_json::from_str(line)
            .map_err(|e| format!("json line {} in {}: {e}", line_no + 1, path.display()))?;
        if guid.is_empty()
            && let Some(g) = &doc.guid
        {
            guid = g.clone();
        }
        // The exporter stores the class body under the empty key; older runs
        // wrapped it in one extra map level, which we detect and unwrap.
        let body = doc
            .data
            .get("")
            .or_else(|| doc.data.get(&doc.class))
            .cloned()
            .unwrap_or_default();
        let body = match (&body, doc.data.contains_key("")) {
            (serde_json::Value::Object(map), true)
                if map.len() == 1 && map.contains_key(&doc.class) =>
            {
                map[&doc.class].clone()
            }
            _ => body,
        };
        let class_id = class_id_for(&doc.class);
        if class_id == 4 || class_id == 224 {
            // Identify the root transform: Transform/RectTransform whose
            // m_Father is {fileID: 0}.
            let father = body
                .get("m_Father")
                .and_then(|f| f.get("fileID"))
                .and_then(serde_json::Value::as_i64);
            if father == Some(0) {
                root_transform = Some(doc.file_id);
            }
        }
        let mut root = yaml_rust2::yaml::Hash::new();
        root.insert(
            yaml_rust2::Yaml::String(doc.class.clone()),
            json_to_yaml(body),
        );
        documents.push(Document {
            class_id,
            file_id: doc.file_id,
            stripped: false,
            data: yaml_rust2::Yaml::Hash(root),
        });
    }
    if documents.is_empty() {
        return Err("empty prefab export".into());
    }
    let root = root_transform
        .or_else(|| {
            documents
                .iter()
                .find(|d| d.class_id == 4 || d.class_id == 224)
                .map(|d| d.file_id)
        })
        .ok_or("prefab export has no transform root")?;
    Ok(PrefabLoad {
        guid,
        documents,
        root_transform_file_id: root,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_exported_row_structure() {
        // Real exporter format: class body under the empty key, array wrapper
        // for m_Component, guid carried on every row.
        let sample = concat!(
            "{\"path\":\"x.prefab\",\"class\":\"GameObject\",\"file_id\":100,\"guid\":\"050013d8abcd\",\"data\":{\"\":{\"GameObject\":{\"m_Name\":\"Tip\",\"m_Component\":{\"\":[{\"component\":{\"fileID\":200}}]}}}}}\n",
            "{\"path\":\"x.prefab\",\"class\":\"RectTransform\",\"file_id\":200,\"guid\":\"050013d8abcd\",\"data\":{\"\":{\"RectTransform\":{\"m_Father\":{\"fileID\":0},\"m_LocalPosition\":{\"x\":0.0,\"y\":0.0,\"z\":0.0},\"m_LocalRotation\":{\"x\":0.0,\"y\":0.0,\"z\":0.0,\"w\":1.0},\"m_LocalScale\":{\"x\":1.0,\"y\":1.0,\"z\":1.0},\"m_AnchorMin\":{\"x\":0.0,\"y\":0.0},\"m_AnchorMax\":{\"x\":0.0,\"y\":0.0},\"m_AnchoredPosition\":{\"x\":0.0,\"y\":0.0},\"m_SizeDelta\":{\"x\":10.0,\"y\":10.0},\"m_Pivot\":{\"x\":0.5,\"y\":0.5}}}}}\n"
        );
        let dir = std::env::temp_dir().join("prefab_export_test");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("t.json");
        std::fs::write(&f, sample).unwrap();
        let load = load_exported_prefab(&f).unwrap();
        assert_eq!(load.documents.len(), 2);
        assert_eq!(load.root_transform_file_id, 200);
        assert_eq!(load.guid, "050013d8abcd");
        let go = load.documents.iter().find(|d| d.class_id == 1).unwrap();
        assert_eq!(go.data["GameObject"]["m_Name"].as_str().unwrap(), "Tip");
        // The component array wrapper must decode to a real sequence.
        let components = go.data["GameObject"]["m_Component"].as_vec().unwrap();
        assert_eq!(components[0]["component"]["fileID"].as_i64(), Some(200));
        let rt = load.documents.iter().find(|d| d.class_id == 224).unwrap();
        assert_eq!(rt.file_id, 200);
    }

    #[test]
    fn handles_legacy_double_wrapped_data() {
        // Old exports nested the class body one level deeper under "".
        let sample = concat!(
            "{\"class\":\"GameObject\",\"file_id\":100,\"guid\":\"g\",\"data\":{\"\":{\"GameObject\":{\"m_Name\":\"Old\",\"m_Component\":{\"\":[]}}}}}\n",
            "{\"class\":\"RectTransform\",\"file_id\":200,\"guid\":\"g\",\"data\":{\"\":{\"RectTransform\":{\"m_Father\":{\"fileID\":0},\"m_LocalPosition\":{\"x\":0,\"y\":0,\"z\":0},\"m_LocalRotation\":{\"x\":0,\"y\":0,\"z\":0,\"w\":1},\"m_LocalScale\":{\"x\":1,\"y\":1,\"z\":1}}}}}\n"
        );
        let dir = std::env::temp_dir().join("prefab_export_test");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("legacy.json");
        std::fs::write(&f, sample).unwrap();
        let load = load_exported_prefab(&f).unwrap();
        let go = &load.documents[0];
        assert_eq!(go.data["GameObject"]["m_Name"].as_str(), Some("Old"));
    }
}
