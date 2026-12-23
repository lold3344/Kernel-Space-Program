fn main() {}

#[cfg(test)]
use std::collections::BTreeMap;

#[cfg(test)]
use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    unity::{self, Scene},
};
#[cfg(test)]
use yaml_rust2::Yaml;

#[cfg(test)]
fn serialized_references(value: &Yaml, output: &mut Vec<(i64, Option<String>)>) {
    match value {
        Yaml::Hash(mapping) => {
            if let Some(file_id) = value["fileID"].as_i64() {
                if file_id != 0 {
                    output.push((file_id, value["guid"].as_str().map(str::to_owned)));
                }
            }
            for child in mapping.values() {
                serialized_references(child, output);
            }
        }
        Yaml::Array(items) => {
            for child in items {
                serialized_references(child, output);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
fn component_owner(scene: &Scene, component_id: i64) -> Option<(i64, String)> {
    scene.documents().iter().find_map(|document| {
        if document.class_id != 1 {
            return None;
        }
        let components = document.data["GameObject"]["m_Component"].as_vec()?;
        let owns_component = components
            .iter()
            .any(|component| component["component"]["fileID"].as_i64() == Some(component_id));
        owns_component.then(|| {
            (
                document.file_id,
                document.data["GameObject"]["m_Name"]
                    .as_str()
                    .unwrap_or("<unnamed>")
                    .to_owned(),
            )
        })
    })
}

#[cfg(test)]
#[test]
fn audit_original_psystem_spawn_scene() {
    let Some(root) = ksp_assets::install_root() else {
        eprintln!("SKIP: KSP install/export is unavailable");
        return;
    };
    let assets_root = root.join("Assets");
    let path = assets_root.join("_Scenes/PSystemSpawn.unity");
    let source_text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read original {}: {error}", path.display()));
    let source = Scene::from_documents(
        unity::parse_as(&source_text, "PSystemSpawn.unity")
            .expect("original PSystemSpawn scene must parse"),
    )
    .expect("original PSystemSpawn scene IDs must be unique");
    let index = GuidIndex::scan(&assets_root).expect("KSP Assets GUID index must load");
    let collected = SceneAssets::try_collect(&source, &index, |_, _| Ok(()))
        .unwrap_or_else(|error| panic!("PSystemSpawn loader collection failed: {error}"));

    println!(
        "PSystemSpawn: {} serialized documents",
        collected.documents.documents().len()
    );
    println!("Camera audit:");
    for camera in &collected.cameras {
        let (game_object_id, name) =
            component_owner(&collected.documents, camera.component_id).unwrap_or_default();
        println!(
            "  {name:?} GameObject={game_object_id} camera={} enabled={} active={} depth={} ortho={} fov={} clip={}..{} culling={:#010x}",
            camera.component_id,
            camera.enabled,
            camera.active_in_hierarchy,
            camera.depth,
            camera.orthographic,
            camera.field_of_view_degrees,
            camera.near,
            camera.far,
            camera.culling_mask,
        );
    }

    println!("Graph audit:");
    for node in &collected.graph.nodes {
        if !node.cameras.is_empty() || !node.renderers.is_empty() || !node.meshes.is_empty() {
            println!(
                "  {:?} GameObject={} transform={} active={} pos={:?} scale={:?} cameras={:?} meshes={:?} materials={:?}",
                node.name,
                node.game_object_id,
                node.transform_id,
                node.active_in_hierarchy,
                node.local_position,
                node.local_scale,
                node.cameras,
                node.meshes,
                node.materials,
            );
        }
    }
    println!(
        "Mesh loader: {} instances, {} decoded meshes, {} materials, {} textures, {} failures",
        collected.meshes.instances.len(),
        collected.meshes.meshes.len(),
        collected.meshes.materials.len(),
        collected.meshes.textures.len(),
        collected.meshes.failures.len(),
    );
    for failure in &collected.meshes.failures {
        let name = collected
            .graph
            .nodes
            .iter()
            .find(|node| node.game_object_id == failure.game_object_id)
            .map_or("<unknown>", |node| node.name.as_str());
        println!(
            "  unresolved mesh/material: object={name:?} id={} guid={:?}: {}",
            failure.file_id, failure.guid, failure.message
        );
    }

    let mut refs_by_document: BTreeMap<i32, usize> = BTreeMap::new();
    let mut unresolved = Vec::new();
    let mut resolved_assets: BTreeMap<String, usize> = BTreeMap::new();
    for document in collected.documents.documents() {
        let mut references = Vec::new();
        serialized_references(&document.data, &mut references);
        *refs_by_document.entry(document.class_id).or_default() += references.len();
        for (file_id, guid) in references {
            match guid {
                Some(guid) => match index.resolve(&guid) {
                    Some(asset_path) => *resolved_assets
                        .entry(asset_path.display().to_string())
                        .or_default() += 1,
                    None => unresolved.push(format!(
                        "doc={} class={} external guid={guid} fileID={file_id} (GUID absent from Assets index)",
                        document.file_id, document.class_id
                    )),
                },
                None if collected.documents.document(file_id).is_none() => unresolved.push(format!(
                    "doc={} class={} local fileID={file_id} (no document in expanded scene)",
                    document.file_id, document.class_id
                )),
                None => {}
            }
        }
    }
    println!("Serialized reference totals by Unity class: {refs_by_document:?}");
    println!("Resolved external asset references:");
    for (asset, count) in resolved_assets {
        println!("  {count}x {asset}");
    }
    println!(
        "Explicit unresolved serialized references ({}):",
        unresolved.len()
    );
    for reference in unresolved {
        println!("  {reference}");
    }
}
