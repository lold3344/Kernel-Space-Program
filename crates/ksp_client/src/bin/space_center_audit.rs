use std::{collections::BTreeSet, path::Path};

use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    scene_graph::SceneGraph,
    space_center,
    unity::{self, Scene},
};
use yaml_rust2::Yaml;

#[derive(Debug)]
struct Audit {
    facilities: Vec<FacilityRecord>,
    unresolved: BTreeSet<String>,
    loader_error: Option<String>,
}

#[derive(Debug)]
struct FacilityRecord {
    name: &'static str,
    game_object_id: i64,
    transform_id: i64,
    parent_transform_id: Option<i64>,
    local_position: [f64; 3],
    world_position: [f64; 3],
    active_in_hierarchy: bool,
}

fn audit(path: &Path, index: &GuidIndex) -> Result<Audit, String> {
    let source =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let scene = Scene::from_documents(unity::parse_as(&source, "spaceCenter.unity")?)?;
    let mut unresolved = BTreeSet::new();
    for document in scene.documents() {
        collect_unresolved(
            &document.data,
            document.file_id,
            &scene,
            index,
            &mut unresolved,
        );
    }

    let graph = SceneGraph::from_scene(&scene)?;
    let facilities = facility_records(&scene, &graph);
    let loader_error = SceneAssets::try_collect(&scene, index, |_, _| Ok(())).err();

    Ok(Audit {
        facilities,
        unresolved,
        loader_error,
    })
}

fn facility_records(scene: &Scene, graph: &SceneGraph) -> Vec<FacilityRecord> {
    let mut records: Vec<_> = space_center::facilities(scene, graph)
        .into_iter()
        .filter_map(|facility| {
            let node = graph
                .nodes
                .iter()
                .find(|node| node.game_object_id == facility.game_object_id)?;
            Some(FacilityRecord {
                name: facility.name,
                game_object_id: facility.game_object_id,
                transform_id: node.transform_id,
                parent_transform_id: node.parent,
                local_position: node.local_position,
                world_position: [
                    node.world_matrix[0][3],
                    node.world_matrix[1][3],
                    node.world_matrix[2][3],
                ],
                active_in_hierarchy: facility.active_in_hierarchy,
            })
        })
        .collect();
    records.sort_by_key(|facility| (facility.name, facility.game_object_id));
    records
}

fn collect_unresolved(
    value: &Yaml,
    owner_id: i64,
    scene: &Scene,
    index: &GuidIndex,
    unresolved: &mut BTreeSet<String>,
) {
    match value {
        Yaml::Array(items) => {
            for item in items {
                collect_unresolved(item, owner_id, scene, index, unresolved);
            }
        }
        Yaml::Hash(map) => {
            let has_guid = map.contains_key(&Yaml::String("guid".into()));
            if has_guid {
                let guid = value["guid"].as_str().unwrap_or("<invalid>");
                let asset_type = value["type"].as_i64();
                if asset_type != Some(0) && index.resolve(guid).is_none() {
                    let file_id = value["fileID"].as_i64().unwrap_or_default();
                    unresolved.insert(format!(
                        "document {owner_id}: unresolved external reference fileID={file_id} guid={guid} type={asset_type:?}"
                    ));
                }
            } else if let Some(file_id) = value["fileID"].as_i64()
                && file_id != 0
                && scene.document(file_id).is_none()
            {
                unresolved.insert(format!(
                    "document {owner_id}: dangling local reference fileID={file_id}"
                ));
            }
            for child in map.values() {
                collect_unresolved(child, owner_id, scene, index, unresolved);
            }
        }
        _ => (),
    }
}

fn run() -> Result<(), String> {
    let root = ksp_assets::install_root().ok_or("KSP install root not found")?;
    let assets = root.join("Assets");
    let scene_path = assets.join("_Scenes/spaceCenter.unity");
    let index = GuidIndex::scan(&assets).map_err(|error| format!("GUID index: {error}"))?;
    let report = audit(&scene_path, &index)?;

    println!("Facilities ({}):", report.facilities.len());
    for facility in &report.facilities {
        println!(
            "  {}: GameObject={} Transform={} parent={:?} local={:?} world={:?} active={}",
            facility.name,
            facility.game_object_id,
            facility.transform_id,
            facility.parent_transform_id,
            facility.local_position,
            facility.world_position,
            facility.active_in_hierarchy
        );
    }
    println!(
        "Unresolved serialized references ({}):",
        report.unresolved.len()
    );
    for dependency in &report.unresolved {
        println!("  {dependency}");
    }
    match report.loader_error {
        Some(error) => println!("SceneAssets::try_collect: unresolved/failed: {error}"),
        None => println!("SceneAssets::try_collect: succeeded"),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("spaceCenter audit failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audits_original_space_center_objects_transforms_and_dependencies() {
        let Some(root) = ksp_assets::install_root() else {
            eprintln!("skipping: KSP install root is unavailable");
            return;
        };
        let assets = root.join("Assets");
        let scene_path = assets.join("_Scenes/spaceCenter.unity");
        if !scene_path.is_file() {
            eprintln!("skipping: {} is unavailable", scene_path.display());
            return;
        }
        let index = GuidIndex::scan(&assets).expect("index original KSP asset GUIDs");
        let report = audit(&scene_path, &index).expect("audit original spaceCenter scene");

        assert!(
            !report.facilities.is_empty(),
            "the original scene should expose at least one recognized facility"
        );
        for facility in &report.facilities {
            assert_ne!(facility.game_object_id, 0);
            assert_ne!(facility.transform_id, 0);
            assert!(
                facility
                    .local_position
                    .iter()
                    .all(|value| value.is_finite())
            );
            assert!(
                facility
                    .world_position
                    .iter()
                    .all(|value| value.is_finite())
            );
        }

        eprintln!("spaceCenter facilities: {:#?}", report.facilities);
        eprintln!("unresolved dependencies: {:#?}", report.unresolved);
        eprintln!("SceneAssets::try_collect error: {:#?}", report.loader_error);
    }
}
