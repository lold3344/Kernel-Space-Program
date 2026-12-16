//! Reader for `unity-to-rust-tools/out` exports (`*.full.json` scenes and
//! `prefabs/*.json`). Converts them into the project's `unity::Scene` /
//! `unity::Document` form so the runtime consumes the exporter output instead
//! of re-parsing Unity YAML.
//!
//! Two on-disk shapes are supported:
//!  - whole-file JSON (`kspMainMenu.full.json`): one object with a
//!    `documents` array of `{objectName, anchor, line, data: UnityNode}`;
//!  - NDJSON (all other scenes and every `prefabs/*.json`): one document per
//!    line as `{class, file_id, data: {"": {Class: {...}}}}`.

use crate::unity::{Document, Scene};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::path::Path;
use yaml_rust2::{yaml::Hash, Yaml};

/// Parse an exported `*.full.json` scene into a [`Scene`].
///
/// The format is auto-detected: a leading `{` means whole-file JSON, anything
/// else is treated as NDJSON. Duplicate file IDs are rejected by [`Scene`].
pub fn scene_from_full_json(input: &str) -> Result<Scene, String> {
    let trimmed = input.trim_start_matches('\u{feff}').trim_start();
    // Whole-file exports are pretty-printed and open with a bare `{`; NDJSON
    // exports have one complete document object per line.
    let first_line = trimmed.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let whole_file = first_line.trim() == "{"
        || serde_json::from_str::<Value>(first_line)
            .map(|v| v.get("documents").is_some())
            .unwrap_or(false);
    let documents = if whole_file {
        let file: ExportedFile =
            serde_json::from_str(trimmed).map_err(|e| format!("full.json parse: {e}"))?;
        file.documents
            .into_iter()
            .map(ExportedObject::into_document)
            .collect::<Result<_, _>>()?
    } else {
        parse_ndjson_documents(trimmed)?
    };
    Scene::from_documents(documents)
}

/// Load an exported scene from disk.
pub fn load_exported_scene(path: &Path) -> Result<Scene, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("exported scene read {}: {e}", path.display()))?;
    scene_from_full_json(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Debug helper: convert to documents, then report the first GameObject whose
/// `m_Component` is not a YAML sequence (diagnoses converter shape issues).
pub fn diagnose_components(scene: &Scene) -> Option<String> {
    for doc in scene.documents().iter().filter(|d| d.class_id == 1) {
        let c = &doc.data["GameObject"]["m_Component"];
        if c.as_vec().is_none() {
            return Some(format!("GameObject {} m_Component = {c:?}", doc.file_id));
        }
    }
    None
}

/// NDJSON document rows (`{"class","file_id","data":{"":{Class:{...}}}}`).
fn parse_ndjson_documents(input: &str) -> Result<Vec<Document>, String> {
    let mut documents = Vec::new();
    for (index, line) in input.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let row: NdjsonRow = serde_json::from_str(line)
            .map_err(|e| format!("ndjson line {}: {e}", index + 1))?;
        documents.push(row.into_document()?);
    }
    Ok(documents)
}

/// Whole-file form: `{ "documents": [ ... ] }` where each document carries a
/// UnityNode tree (`{name, children|value}`).
#[derive(Debug, Deserialize)]
struct ExportedFile {
    documents: Vec<ExportedObject>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportedObject {
    object_name: String,
    anchor: i64,
    data: UnityNode,
}

impl ExportedObject {
    fn into_document(self) -> Result<Document, String> {
        let class_id = class_id_for(&self.object_name);
        let class_body = self
            .data
            .children
            .into_iter()
            .next()
            .ok_or_else(|| format!("{} {}: empty document body", self.object_name, self.anchor))?;
        let mut root = Hash::new();
        root.insert(
            Yaml::String(class_body.name.clone()),
            unity_node_to_yaml(class_body),
        );
        Ok(Document {
            class_id,
            file_id: self.anchor,
            stripped: false,
            data: Yaml::Hash(root),
        })
    }
}

/// NDJSON row form used by every non-`kspMainMenu` scene and by prefabs.
#[derive(Debug, Deserialize)]
struct NdjsonRow {
    class: String,
    file_id: i64,
    data: Map<String, Value>,
}

impl NdjsonRow {
    fn into_document(self) -> Result<Document, String> {
        let class_id = class_id_for(&self.class);
        // The exporter stores the class body under the empty key; older runs
        // wrapped it in one extra map level, which we detect and unwrap.
        let body = self
            .data
            .get("")
            .or_else(|| self.data.get(&self.class))
            .cloned()
            .unwrap_or_default();
        let body = match (&body, self.data.contains_key("")) {
            (Value::Object(map), true)
                if map.len() == 1 && map.contains_key(&self.class) =>
            {
                map[&self.class].clone()
            }
            _ => body,
        };
        let mut root = Hash::new();
        root.insert(
            Yaml::String(self.class.clone()),
            json_to_yaml(body),
        );
        Ok(Document {
            class_id,
            file_id: self.file_id,
            stripped: false,
            data: Yaml::Hash(root),
        })
    }
}

/// UnityNode as emitted by `unity-parse --full`: `{"name", "value"?,
/// "children"?}`. Arrays use an empty-named child per element.
#[derive(Debug, Deserialize)]
struct UnityNode {
    name: String,
    #[serde(default)]
    value: Option<Value>,
    #[serde(default)]
    children: Vec<UnityNode>,
}

fn unity_node_to_yaml(node: UnityNode) -> Yaml {
    if let Some(value) = node.value {
        return json_to_yaml(value);
    }
    if node.children.iter().all(|c| c.name.is_empty()) && !node.children.is_empty() {
        return Yaml::Array(node.children.into_iter().map(unity_node_to_yaml).collect());
    }
    let mut hash = Hash::new();
    for child in node.children {
        if child.name.is_empty() {
            // A stray array element inside a map: cannot represent both. Keep
            // the map shape (callers index by field name) and skip it.
            continue;
        }
        hash.insert(Yaml::String(child.name.clone()), unity_node_to_yaml(child));
    }
    Yaml::Hash(hash)
}

/// Convert a `serde_json` value to `yaml_rust2::Yaml`, preserving the
/// integer/real split that the scene graph relies on.
pub fn json_to_yaml(value: Value) -> Yaml {
    match value {
        Value::Null => Yaml::Null,
        Value::Bool(b) => Yaml::Boolean(b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Yaml::Integer(i)
            } else if let Some(f) = n.as_f64() {
                Yaml::Real(f.to_string())
            } else {
                Yaml::BadValue
            }
        }
        Value::String(s) => Yaml::String(s),
        Value::Array(a) => Yaml::Array(a.into_iter().map(json_to_yaml).collect()),
        Value::Object(map) => {
            // The exporter wraps arrays as `{"": elements}` — a JSON array for
            // multiple elements, a single bare object for a one-element list.
            if let Some(array) = try_array_map(&map) {
                return array;
            }
            let mut hash = Hash::new();
            for (k, v) in map {
                hash.insert(Yaml::String(k), json_to_yaml(v));
            }
            Yaml::Hash(hash)
        }
    }
}

/// The exporter encodes arrays as `{"": elements}` — a real JSON array for
/// multiple elements, but a single bare object when the list has one entry.
/// Detect exactly that wrapper and return a real YAML sequence.
fn try_array_map(map: &Map<String, Value>) -> Option<Yaml> {
    if map.len() != 1 {
        return None;
    }
    let (key, value) = map.iter().next()?;
    if !key.is_empty() {
        return None;
    }
    match value {
        Value::Array(items) => Some(Yaml::Array(
            items.iter().cloned().map(json_to_yaml).collect(),
        )),
        Value::Object(_) => Some(Yaml::Array(vec![json_to_yaml(value.clone())])),
        _ => None,
    }
}

/// Unity class name → class id. Mirrors `unity-to-rust-tools/src/class_names.rs`;
/// `Class_<n>` names round-trip to their numeric id.
pub fn class_id_for(name: &str) -> i32 {
    match name {
        "GameObject" => 1,
        "Transform" => 4,
        "Behaviour" => 8,
        "Camera" => 20,
        "Material" => 21,
        "MeshRenderer" => 23,
        "Renderer" => 25,
        "Texture" => 27,
        "Texture2D" => 28,
        "MeshFilter" => 33,
        "Mesh" => 43,
        "Shader" => 48,
        "Rigidbody" => 54,
        "MeshCollider" => 64,
        "BoxCollider" => 65,
        "AnimationClip" => 74,
        "AudioListener" => 81,
        "AudioSource" => 82,
        "AudioClip" => 83,
        "RenderTexture" => 84,
        "Cubemap" => 89,
        "Avatar" => 90,
        "AnimatorController" => 91,
        "Animator" => 95,
        "TrailRenderer" => 96,
        "RenderSettings" => 104,
        "Light" => 108,
        "Animation" => 111,
        "MonoBehaviour" => 114,
        "MonoScript" => 115,
        "Projector" => 119,
        "LineRenderer" => 120,
        "Flare" => 121,
        "Halo" => 123,
        "Font" => 128,
        "PhysicMaterial" => 134,
        "SphereCollider" => 135,
        "CapsuleCollider" => 136,
        "SkinnedMeshRenderer" => 137,
        "CharacterController" => 143,
        "CharacterJoint" => 144,
        "SpringJoint" => 145,
        "HingeJoint" => 146,
        "ConfigurableJoint" => 153,
        "TerrainCollider" => 154,
        "TerrainData" => 156,
        "LightmapSettings" => 157,
        "ParticleSystem" => 198,
        "ParticleSystemRenderer" => 199,
        "LODGroup" => 205,
        "SpriteRenderer" => 212,
        "Sprite" => 213,
        "Terrain" => 218,
        "LensFlare" => 220,
        "AnimatorOverrideController" => 221,
        "CanvasRenderer" => 222,
        "Canvas" => 223,
        "RectTransform" => 224,
        "CanvasGroup" => 225,
        "LightProbes" => 258,
        "LightingDataAsset" => 259,
        "PlayableDirector" => 320,
        "PrefabInstance" => 1001,
        "LightingSettings" => 850595691,
        "SceneRoots" => 1660057539,
        other => other
            .strip_prefix("Class_")
            .and_then(|n| n.parse().ok())
            .unwrap_or(-1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whole_file_full_json() {
        let input = r#"{
            "file": "x.unity",
            "documents": [
                {"objectName": "GameObject", "anchor": 1, "line": 3,
                 "data": {"name": "", "children": [
                    {"name": "GameObject", "children": [
                        {"name": "m_Name", "value": "Root"},
                        {"name": "m_IsActive", "value": 1},
                        {"name": "m_Component", "children": [
                            {"name": "", "children": [
                                {"name": "component", "children": [
                                    {"name": "fileID", "value": 2}]}]}]}]}]}},
                {"objectName": "Transform", "anchor": 2, "line": 10,
                 "data": {"name": "", "children": [
                    {"name": "Transform", "children": [
                        {"name": "m_GameObject", "children": [{"name": "fileID", "value": 1}]},
                        {"name": "m_Father", "children": [{"name": "fileID", "value": 0}]},
                        {"name": "m_LocalPosition", "children": [
                            {"name": "x", "value": 0}, {"name": "y", "value": 0}, {"name": "z", "value": 0}]},
                        {"name": "m_LocalRotation", "children": [
                            {"name": "x", "value": 0}, {"name": "y", "value": 0},
                            {"name": "z", "value": 0}, {"name": "w", "value": 1}]},
                        {"name": "m_LocalScale", "children": [
                            {"name": "x", "value": 1}, {"name": "y", "value": 1}, {"name": "z", "value": 1}]}
                    ]}]}}
            ]
        }"#;
        let scene = scene_from_full_json(input).unwrap();
        assert_eq!(scene.documents().len(), 2);
        let graph = crate::scene_graph::SceneGraph::from_scene(&scene).unwrap();
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.nodes[0].name, "Root");
    }

    #[test]
    fn parses_ndjson_rows_and_arrays() {
        let input = concat!(
            "{\"class\":\"GameObject\",\"file_id\":1,\"data\":{\"\":{\"GameObject\":{\"m_Name\":\"N\",\"m_IsActive\":1,\"m_Component\":{\"\":[{\"component\":{\"fileID\":2}}]}}}}}\n",
            "{\"class\":\"Transform\",\"file_id\":2,\"data\":{\"\":{\"Transform\":{\"m_GameObject\":{\"fileID\":1},\"m_Father\":{\"fileID\":0},\"m_LocalPosition\":{\"x\":0,\"y\":0,\"z\":0},\"m_LocalRotation\":{\"x\":0,\"y\":0,\"z\":0,\"w\":1},\"m_LocalScale\":{\"x\":1,\"y\":1,\"z\":1}}}}}\n"
        );
        let scene = scene_from_full_json(input).unwrap();
        let graph = crate::scene_graph::SceneGraph::from_scene(&scene).unwrap();
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.nodes[0].game_object_id, 1);
        assert_eq!(graph.nodes[0].transform_id, 2);
    }

    #[test]
    fn unwraps_legacy_double_wrapped_data() {
        // Old exports nested the class body one level deeper under "".
        let input = "{\"class\":\"GameObject\",\"file_id\":7,\"data\":{\"\":{\"GameObject\":{\"m_Name\":\"Old\",\"m_IsActive\":1,\"m_Component\":{\"\":[]}}}}}";
        let scene = scene_from_full_json(input).unwrap();
        let doc = scene.document(7).unwrap();
        assert_eq!(doc.data["GameObject"]["m_Name"].as_str(), Some("Old"));
    }

    #[test]
    fn class_ids_match_exporter() {
        assert_eq!(class_id_for("GameObject"), 1);
        assert_eq!(class_id_for("MonoBehaviour"), 114);
        assert_eq!(class_id_for("Class_124"), 124);
        assert_eq!(class_id_for("Class_196"), 196);
        assert_eq!(class_id_for("NavMeshSettings"), -1);
    }

    #[test]
    fn json_numbers_keep_int_real_split() {
        let int = json_to_yaml(serde_json::json!(5));
        let real = json_to_yaml(serde_json::json!(0.5));
        assert!(matches!(int, Yaml::Integer(5)));
        assert!(matches!(real, Yaml::Real(_)));
    }

    /// Smoke test against the real exporter output, when available. Skipped
    /// silently on machines without the export directory.
    #[test]
    fn loads_real_exported_scenes() {
        let out = std::path::Path::new(r"C:\Users\lold\Documents\GitHub\unity-to-rust-tools\out");
        if !out.is_dir() {
            return;
        }
        for name in ["kspMainMenu", "ksploading"] {
            let path = out.join(name).join(format!("{name}.full.json"));
            if !path.is_file() {
                continue;
            }
            let scene = load_exported_scene(&path).unwrap();
            assert!(!scene.documents().is_empty(), "{name}: no documents");
            if let Some(diag) = diagnose_components(&scene) {
                panic!("{name}: {diag}");
            }
            let graph = crate::scene_graph::SceneGraph::from_scene(&scene).unwrap();
            assert!(!graph.nodes.is_empty(), "{name}: no nodes");
            // GameObjects without transforms must not exist in a valid scene.
            let cameras = graph.cameras(&scene);
            assert!(cameras.is_ok(), "{name}: cameras failed: {:?}", cameras.err());
        }
    }
}
