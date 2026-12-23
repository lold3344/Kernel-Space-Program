//! Loader-backed scene data for the original KSC scene.
//!
//! This exposes serialized facility GameObjects and their transforms for a
//! future runtime without inventing facility geometry or scene content.

use std::path::Path;

use ksp_assets::{SceneAssets, guid::GuidIndex, space_center::Facility, unity::Scene};

#[derive(Debug, Clone, PartialEq)]
pub struct FacilityNode {
    pub name: &'static str,
    pub game_object_id: i64,
    pub transform_id: i64,
    pub parent_transform_id: Option<i64>,
    pub layer: u8,
    pub local_position: [f64; 3],
    pub world_position: [f64; 3],
    pub active_in_hierarchy: bool,
}

pub struct SpaceCenterScene {
    pub source: SceneAssets,
    pub facilities: Vec<FacilityNode>,
}

impl SpaceCenterScene {
    pub fn active_facilities(&self) -> impl Iterator<Item = &FacilityNode> {
        self.facilities
            .iter()
            .filter(|facility| facility.active_in_hierarchy)
    }
}

/// Loads the original scene through the shared prefab, graph, camera, mesh,
/// and UI loaders, then extracts facility nodes from the expanded scene graph.
pub fn load_space_center_scene(
    scene_path: impl AsRef<Path>,
    asset_root: impl AsRef<Path>,
) -> Result<SpaceCenterScene, String> {
    let scene_path = scene_path.as_ref();
    let asset_root = asset_root.as_ref();
    let text = std::fs::read_to_string(scene_path)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let scene = Scene::from_documents(
        ksp_assets::unity::parse_as(&text, "spaceCenter.unity")
            .map_err(|error| error.to_string())?,
    )?;
    let index = GuidIndex::scan(asset_root)
        .map_err(|error| format!("{}: {error}", asset_root.display()))?;
    let source = SceneAssets::try_collect(&scene, &index, |_, _| Ok(()))?;
    let facilities = ksp_assets::space_center::facilities(&source.documents, &source.graph)
        .into_iter()
        .filter_map(|facility| facility_node(&source, facility))
        .collect();

    Ok(SpaceCenterScene { source, facilities })
}

fn facility_node(source: &SceneAssets, facility: Facility) -> Option<FacilityNode> {
    let node = source
        .graph
        .nodes
        .iter()
        .find(|node| node.game_object_id == facility.game_object_id)?;
    Some(FacilityNode {
        name: facility.name,
        game_object_id: facility.game_object_id,
        transform_id: node.transform_id,
        parent_transform_id: node.parent,
        layer: node.layer,
        local_position: node.local_position,
        world_position: [
            node.world_matrix[0][3],
            node.world_matrix[1][3],
            node.world_matrix[2][3],
        ],
        active_in_hierarchy: facility.active_in_hierarchy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE_SCENE: &str =
        r"C:\MGames\In Development\Kerbal Space Program\Assets\_Scenes\spaceCenter.unity";
    const ASSET_ROOT: &str = r"C:\MGames\In Development\Kerbal Space Program\Assets";

    #[test]
    fn loads_original_serialized_space_center_and_active_facility_nodes() {
        let loaded = load_space_center_scene(SOURCE_SCENE, ASSET_ROOT)
            .expect("load original serialized spaceCenter scene and indexed assets");

        assert!(!loaded.source.documents.documents().is_empty());
        assert!(
            loaded
                .source
                .graph
                .nodes
                .iter()
                .any(|node| node.name == "KSC")
        );
        assert!(loaded.source.cameras.is_empty());

        for name in [
            "Administration",
            "AstronautComplex",
            "LaunchPad",
            "MissionControl",
            "RnD",
            "Runway",
            "SPH",
            "VAB",
        ] {
            let facility = loaded
                .facilities
                .iter()
                .find(|facility| facility.name == name)
                .unwrap_or_else(|| panic!("original serialized scene is missing {name}"));
            assert_ne!(facility.game_object_id, 0);
            assert_ne!(facility.transform_id, 0);
            assert!(
                facility.active_in_hierarchy,
                "{name} is inactive in source scene"
            );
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
        assert_eq!(loaded.active_facilities().count(), loaded.facilities.len());
        for (name, expected_layer) in [
            ("Administration", 0),
            ("LaunchPad", 15),
            ("MissionControl", 15),
            ("RnD", 15),
            ("VAB", 15),
        ] {
            let facility = loaded
                .facilities
                .iter()
                .find(|facility| facility.name == name)
                .unwrap();
            assert_eq!(
                facility.layer, expected_layer,
                "serialized layer for {name}"
            );
        }
    }
}
