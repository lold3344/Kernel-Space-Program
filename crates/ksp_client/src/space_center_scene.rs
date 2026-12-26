//! Prepare original KSC scene assets without treating facility markers as geometry.

use crate::prepare::{self, PreparedDraw};
use ksp_assets::SceneAssets;

pub struct PreparedSpaceCenter {
    pub draws: Vec<PreparedDraw>,
}

/// Reuse the expanded scene and shared draw preparation. SpaceCenterCamera2
/// controls the runtime FlightCamera, so a missing local Camera alone isn't fatal.
pub fn prepare_space_center_scene(assets: &SceneAssets) -> Result<PreparedSpaceCenter, String> {
    let active_instances = assets
        .meshes
        .instances
        .iter()
        .filter(|instance| instance.active && instance.renderer_enabled)
        .count();
    let mut draws = prepare::prepare(&assets.meshes);
    draws.retain(|draw| !draw.indices.is_empty());
    let active_cameras = assets
        .cameras
        .iter()
        .filter(|camera| camera.enabled && camera.active_in_hierarchy);
    let active_camera_count = active_cameras.clone().count();
    let camera_layers = active_cameras.fold(0, |mask, camera| mask | camera.culling_mask);
    let draw_layers = draws
        .iter()
        .fold(0, |mask, draw| mask | (1_u32 << draw.layer));
    let missing = unmet_requirements(
        active_instances,
        draw_layers,
        (!assets.cameras.is_empty()).then_some(camera_layers),
    );
    if missing.is_empty() {
        return Ok(PreparedSpaceCenter { draws });
    }

    let roots: Vec<_> = assets
        .graph
        .nodes
        .iter()
        .filter(|node| node.parent.is_none())
        .map(|node| node.name.as_str())
        .collect();
    Err(format!(
        "spaceCenter.unity: {}. Roots={} [{}], Cameras={} (active={active_camera_count}), mesh instances={} (active={active_instances}), prepared draws={}",
        missing.join("; "),
        roots.len(),
        roots.join(", "),
        assets.cameras.len(),
        assets.meshes.instances.len(),
        draws.len(),
    ))
}

fn unmet_requirements(
    active_instances: usize,
    draw_layers: u32,
    camera_layers: Option<u32>,
) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if active_instances == 0 {
        missing.push("no active mesh instances");
    }
    if draw_layers == 0 {
        missing.push("no prepared draws");
    } else if camera_layers.is_some_and(|mask| mask & draw_layers == 0) {
        missing.push("no draws passing active culling masks");
    }
    if !missing.is_empty() && camera_layers.is_none() {
        missing.push(
            "no serialized Camera (SpaceCenterCamera2 needs a PQS anchor and runtime FlightCamera)",
        );
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksp_assets::{guid::GuidIndex, space_center::Facility, unity::Scene};
    use std::path::Path;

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

    #[test]
    fn missing_local_camera_is_advisory_when_draws_exist() {
        assert!(unmet_requirements(1, 1 << 15, None).is_empty());
    }

    #[test]
    fn active_mesh_without_a_draw_still_blocks_navigation() {
        assert_eq!(
            unmet_requirements(1, 0, Some(u32::MAX)),
            ["no prepared draws"]
        );
    }

    #[test]
    fn culling_requires_one_draw_layer_to_match_an_active_camera() {
        let layers = (1 << 15) | (1 << 31);
        for mask in [0, 1, 1 << 14] {
            assert_eq!(
                unmet_requirements(2, layers, Some(mask)),
                ["no draws passing active culling masks"]
            );
        }
        assert!(unmet_requirements(2, layers, Some(1 << 31)).is_empty());
    }

    #[test]
    fn loads_original_serialized_space_center_and_active_facility_nodes() {
        let Some(root) = ksp_assets::install_root() else {
            eprintln!("SKIP: KSP install/export is unavailable");
            return;
        };
        let assets = root.join("Assets");
        let loaded = load_space_center_scene(assets.join("_Scenes/spaceCenter.unity"), &assets)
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
        assert!(loaded.source.meshes.instances.is_empty());
        assert_eq!(
            prepare_space_center_scene(&loaded.source).err().as_deref(),
            Some(concat!(
                "spaceCenter.unity: no active mesh instances; no prepared draws; ",
                "no serialized Camera (SpaceCenterCamera2 needs a PQS anchor and runtime FlightCamera). ",
                "Roots=2 [_UI, SpaceCenterScene], Cameras=0 (active=0), ",
                "mesh instances=0 (active=0), prepared draws=0"
            ))
        );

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
