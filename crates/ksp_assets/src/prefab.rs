//! Conservative expansion of Unity prefab instances into ordinary scene documents.
//!
//! The resolver returns the serialized prefab for a GUID. Expansion is transactional:
//! unsupported or ambiguous input returns an error rather than a partial scene.

use crate::unity::{self, Document, Scene};
use std::collections::{HashMap, HashSet};
use yaml_rust2::Yaml;

/// Materialize active UICanvasPrefabSpawner entries for the normal expansion pass.
/// The serialized pointer targets the canvas wrapper, not a Transform or prefab root.
pub fn with_canvas_spawners(
    scene: &Scene,
    index: &crate::guid::GuidIndex,
) -> Result<Scene, String> {
    const SPAWNER: &str = "12d56374c58c597be8a681c25cc4dc41";
    let graph = crate::scene_graph::SceneGraph::from_scene(scene)?;
    let mut docs = scene.documents().to_vec();
    let mut next = i64::MAX;
    for doc in scene.documents().iter().filter(|d| d.class_id == 114) {
        let data = &doc.data["MonoBehaviour"];
        if data["m_Script"]["guid"].as_str() != Some(SPAWNER)
            || data["m_Enabled"].as_i64() == Some(0)
        {
            continue;
        }
        let owner = data["m_GameObject"]["fileID"]
            .as_i64()
            .ok_or("canvas spawner missing owner")?;
        let node = graph
            .nodes
            .iter()
            .find(|n| n.game_object_id == owner)
            .ok_or("canvas spawner missing transform")?;
        if !node.active_in_hierarchy {
            continue;
        }
        let parent = node.transform_id;
        for item in data["prefabs"]
            .as_vec()
            .ok_or("canvas spawner missing prefabs")?
        {
            let target = &item["prefab"];
            let guid = target["guid"]
                .as_str()
                .ok_or("canvas prefab missing GUID")?;
            let id = target["fileID"]
                .as_i64()
                .ok_or("canvas prefab missing fileID")?;
            let path = index
                .resolve(guid)
                .ok_or_else(|| format!("unresolved canvas prefab {guid}"))?;
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let prefab = Scene::from_documents(unity::parse(&text)?)?;
            let wrapper = prefab
                .document(id)
                .filter(|d| d.class_id == 114)
                .ok_or_else(|| format!("{guid}: missing canvas wrapper {id}"))?;
            let canvas = &wrapper.data["MonoBehaviour"]["canvas"];
            if !canvas["guid"].is_badvalue()
                || !canvas["fileID"]
                    .as_i64()
                    .and_then(|id| prefab.document(id))
                    .is_some_and(|d| d.class_id == 223)
            {
                return Err(format!("{guid}: wrapper {id} missing local Canvas"));
            }
            while scene.document(next).is_some() {
                next -= 1;
            }
            docs.extend(unity::parse(&format!("--- !u!1001 &{next}\nPrefabInstance:\n  m_SourcePrefab: {{fileID: 100100000, guid: {guid}, type: 3}}\n  m_Modification:\n    m_TransformParent: {{fileID: {parent}}}\n    m_Modifications: []\n"))?);
            next -= 1;
        }
    }
    Scene::from_documents(docs)
}

/// Expand prefab instances. Use the returned scene for both `SceneGraph::from_scene`
/// and subsequent graph lookups (including `SceneGraph::cameras`).
pub fn expand<F>(scene: &Scene, mut resolve: F) -> Result<Scene, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut used: HashSet<i64> = scene.documents().iter().map(|d| d.file_id).collect();
    used.insert(0);
    let mut next = i64::MIN;
    let docs = expand_docs(
        scene.documents(),
        &mut resolve,
        &mut Vec::new(),
        &mut used,
        &mut next,
    )?;
    Scene::from_documents(docs)
}

fn expand_docs<F>(
    docs: &[Document],
    resolve: &mut F,
    stack: &mut Vec<String>,
    used: &mut HashSet<i64>,
    next: &mut i64,
) -> Result<Vec<Document>, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    if docs.iter().any(|d| d.stripped) {
        return Err("stripped prefab documents are not supported".into());
    }
    let mut result: Vec<_> = docs
        .iter()
        .filter(|d| d.class_id != 1001)
        .cloned()
        .collect();
    for instance in docs.iter().filter(|d| d.class_id == 1001) {
        let data = &instance.data["PrefabInstance"];
        let guid = data["m_SourcePrefab"]["guid"]
            .as_str()
            .ok_or_else(|| format!("prefab {}: missing source GUID", instance.file_id))?
            .to_ascii_lowercase();
        if guid.len() != 32 || !guid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("prefab {}: invalid source GUID", instance.file_id));
        }
        if stack.contains(&guid) {
            return Err(format!("prefab cycle: {} -> {guid}", stack.join(" -> ")));
        }
        let modification = &data["m_Modification"];
        for field in [
            "m_RemovedComponents",
            "m_RemovedGameObjects",
            "m_AddedGameObjects",
            "m_AddedComponents",
        ] {
            match &modification[field] {
                Yaml::BadValue | Yaml::Null => (),
                Yaml::Array(items) if items.is_empty() => (),
                _ => return Err(format!("prefab {}: unsupported {field}", instance.file_id)),
            }
        }
        let source =
            resolve(&guid).map_err(|e| format!("prefab {} ({guid}): {e}", instance.file_id))?;
        let mut source_docs = unity::parse(&source)?;
        Scene::from_documents(source_docs.clone())?;
        match &modification["m_Modifications"] {
            Yaml::BadValue | Yaml::Null => (),
            Yaml::Array(items) => {
                for item in items {
                    apply_override(&mut source_docs, item, &guid, instance.file_id)?;
                }
            }
            _ => {
                return Err(format!(
                    "prefab {}: invalid modifications",
                    instance.file_id
                ));
            }
        }
        // Nested allocations must not collide with IDs in this source document.
        used.extend(source_docs.iter().map(|d| d.file_id));
        stack.push(guid);
        let expanded = expand_docs(&source_docs, resolve, stack, used, next)?;
        stack.pop();
        let mut ids = HashMap::new();
        for doc in &expanded {
            while used.contains(next) {
                *next = next.checked_add(1).ok_or("exhausted prefab IDs")?;
            }
            ids.insert(doc.file_id, *next);
            used.insert(*next);
        }
        let parent = &modification["m_TransformParent"];
        let parent_id = match parent {
            Yaml::BadValue | Yaml::Null => 0,
            _ if parent["guid"].as_str().is_some() => {
                return Err(format!("prefab {}: external parent", instance.file_id));
            }
            _ => parent["fileID"]
                .as_i64()
                .ok_or_else(|| format!("prefab {}: invalid parent", instance.file_id))?,
        };
        if parent_id != 0
            && !docs
                .iter()
                .any(|doc| doc.file_id == parent_id && matches!(doc.class_id, 4 | 224))
        {
            return Err(format!(
                "prefab {}: invalid parent {parent_id}",
                instance.file_id
            ));
        }
        for mut doc in expanded {
            let old = doc.file_id;
            doc.file_id = ids[&old];
            remap_refs(&mut doc.data, &ids)?;
            if doc.class_id == 4 || doc.class_id == 224 {
                let key = if doc.class_id == 4 {
                    "Transform"
                } else {
                    "RectTransform"
                };
                let transform = get_mut(&mut doc.data, key)?;
                let father = get_mut(transform, "m_Father")?;
                if father["fileID"].as_i64() == Some(0) && parent_id != 0 {
                    *get_mut(father, "fileID")? = Yaml::Integer(parent_id);
                }
            }
            result.push(doc);
        }
    }
    Ok(result)
}

fn get_mut<'a>(value: &'a mut Yaml, key: &str) -> Result<&'a mut Yaml, String> {
    value
        .as_mut_hash()
        .and_then(|h| h.get_mut(&Yaml::String(key.into())))
        .ok_or_else(|| format!("missing field {key}"))
}

fn remap_refs(value: &mut Yaml, ids: &HashMap<i64, i64>) -> Result<(), String> {
    match value {
        Yaml::Array(items) => {
            for item in items {
                remap_refs(item, ids)?;
            }
        }
        Yaml::Hash(map) => {
            let key = Yaml::String("fileID".into());
            if !map.contains_key(&Yaml::String("guid".into()))
                && let Some(id) = map.get_mut(&key)
            {
                let old = id.as_i64().ok_or("invalid local fileID")?;
                if old != 0 {
                    *id = Yaml::Integer(
                        *ids.get(&old)
                            .ok_or_else(|| format!("prefab dangling local reference {old}"))?,
                    );
                }
            }
            for (_, child) in map.iter_mut() {
                remap_refs(child, ids)?;
            }
        }
        _ => (),
    }
    Ok(())
}

fn apply_override(
    docs: &mut [Document],
    item: &Yaml,
    guid: &str,
    instance: i64,
) -> Result<(), String> {
    let target = &item["target"];
    let id = target["fileID"]
        .as_i64()
        .ok_or_else(|| format!("prefab {instance}: invalid override target"))?;
    if !target["guid"]
        .as_str()
        .is_some_and(|g| g.eq_ignore_ascii_case(guid))
    {
        return Err(format!(
            "prefab {instance}: unsupported override target {id}"
        ));
    }
    let path = item["propertyPath"]
        .as_str()
        .ok_or_else(|| format!("prefab {instance}: missing propertyPath"))?;
    let doc = docs
        .iter_mut()
        .find(|d| d.file_id == id)
        .ok_or_else(|| format!("prefab {instance}: unknown override target {id}"))?;
    let allowed = match doc.class_id {
        1 => matches!(path, "m_Name" | "m_IsActive" | "m_Layer"),
        4 | 224 => matches!(
            path,
            "m_LocalPosition.x"
                | "m_LocalPosition.y"
                | "m_LocalPosition.z"
                | "m_LocalRotation.x"
                | "m_LocalRotation.y"
                | "m_LocalRotation.z"
                | "m_LocalRotation.w"
                | "m_LocalScale.x"
                | "m_LocalScale.y"
                | "m_LocalScale.z"
        ),
        _ => false,
    };
    let null_reference = match &item["objectReference"] {
        Yaml::BadValue | Yaml::Null => true,
        reference => reference["fileID"].as_i64() == Some(0),
    };
    if !allowed || !null_reference {
        return Err(format!(
            "prefab {instance}: unsupported override {id}.{path}"
        ));
    }
    let key = match doc.class_id {
        1 => "GameObject",
        4 => "Transform",
        _ => "RectTransform",
    };
    let mut value = get_mut(&mut doc.data, key)?;
    for part in path.split('.') {
        value = get_mut(value, part)?;
    }
    let raw = match &item["value"] {
        Yaml::String(s) | Yaml::Real(s) => s.clone(),
        Yaml::Integer(n) => n.to_string(),
        _ => return Err(format!("prefab {instance}: invalid override value {path}")),
    };
    *value = if path == "m_Name" {
        Yaml::String(raw.clone())
    } else if path == "m_IsActive" || path == "m_Layer" {
        Yaml::Integer(
            raw.parse()
                .map_err(|_| format!("prefab {instance}: invalid integer override {path}"))?,
        )
    } else {
        let number: f64 = raw
            .parse()
            .map_err(|_| format!("prefab {instance}: invalid numeric override {path}"))?;
        if !number.is_finite() {
            return Err(format!("prefab {instance}: non-finite override {path}"));
        }
        Yaml::Real(raw)
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_graph::SceneGraph;
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const OBJECT: &str = "--- !u!1 &1\nGameObject:\n  m_Name: original\n  m_IsActive: 1\n  m_Component:\n  - component: {fileID: 2}\n--- !u!4 &2\nTransform:\n  m_GameObject: {fileID: 1}\n  m_Father: {fileID: 0}\n  m_LocalPosition: {x: 0, y: 0, z: 0}\n  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}\n  m_LocalScale: {x: 1, y: 1, z: 1}\n";
    fn instance(id: i64, guid: &str, modifications: &str) -> String {
        format!(
            "--- !u!1001 &{id}\nPrefabInstance:\n  m_SourcePrefab: {{fileID: 100100000, guid: {guid}, type: 3}}\n  m_Modification:\n    m_TransformParent: {{fileID: 0}}\n    m_Modifications: {modifications}\n"
        )
    }
    fn scene(text: &str) -> Scene {
        Scene::from_documents(unity::parse(text).unwrap()).unwrap()
    }
    #[test]
    fn repeated_nested_instances_get_distinct_ids_and_overrides() {
        let root = scene(&(instance(10, A, "[]") + &instance(11, A, "[]")));
        let inner = format!("{OBJECT}{}", instance(5, B, "[]"));
        let expanded = expand(&root, |g| {
            Ok(if g == A { inner.clone() } else { OBJECT.into() })
        })
        .unwrap();
        let graph = SceneGraph::from_scene(&expanded).unwrap();
        assert_eq!(graph.nodes.len(), 4);
        assert_eq!(
            graph
                .nodes
                .iter()
                .map(|n| n.transform_id)
                .collect::<HashSet<_>>()
                .len(),
            4
        );
        let modifications = format!(
            "\n    - target: {{fileID: 1, guid: {A}, type: 3}}\n      propertyPath: m_Name\n      value: Changed\n      objectReference: {{fileID: 0}}\n"
        );
        let changed = expand(&scene(&instance(10, A, &modifications)), |_| {
            Ok(OBJECT.into())
        })
        .unwrap();
        assert_eq!(
            SceneGraph::from_scene(&changed).unwrap().nodes[0].name,
            "Changed"
        );
    }
    #[test]
    fn scalar_overrides_reject_malformed_object_references() {
        for reference in ["{}", "{fileID: '42'}", "invalid"] {
            let modifications = format!(
                "\n    - target: {{fileID: 1, guid: {A}, type: 3}}\n      propertyPath: m_Name\n      value: Changed\n      objectReference: {reference}\n"
            );
            let root = scene(&instance(10, A, &modifications));
            let err = expand(&root, |_| Ok(OBJECT.into())).unwrap_err();
            assert!(err.contains("unsupported override 1.m_Name"), "{err}");
        }
    }
    #[test]
    fn nested_parent_must_be_a_transform_in_the_containing_prefab() {
        let root = scene(&instance(10, A, "[]"));
        let expand_with_parent = |parent: i64| {
            let nested = instance(5, B, "[]").replace(
                "m_TransformParent: {fileID: 0}",
                &format!("m_TransformParent: {{fileID: {parent}}}"),
            );
            expand(&root, |g| {
                Ok(if g == A {
                    format!("{OBJECT}{nested}")
                } else {
                    OBJECT.into()
                })
            })
        };
        let valid = expand_with_parent(2).unwrap();
        assert_eq!(SceneGraph::from_scene(&valid).unwrap().nodes.len(), 2);
        let err = expand_with_parent(1).unwrap_err();
        assert!(err.contains("prefab 5: invalid parent 1"), "{err}");
    }
    #[test]
    fn rejects_cycles_and_unsupported_overrides() {
        let root = scene(&instance(10, A, "[]"));
        let err = expand(&root, |_| Ok(instance(5, A, "[]"))).unwrap_err();
        assert!(err.contains("cycle"));
        let modifications = format!(
            "\n    - target: {{fileID: 1, guid: {A}, type: 3}}\n      propertyPath: m_Component.Array.size\n      value: 0\n"
        );
        let err = expand(&scene(&instance(10, A, &modifications)), |_| {
            Ok(OBJECT.into())
        })
        .unwrap_err();
        assert!(err.contains("unsupported override"));
    }
}
