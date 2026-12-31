//! Prepare original KSC scene assets without treating facility markers as geometry.

use crate::prepare::{self, PreparedDraw};
use ksp_assets::{SceneAssets, scene_graph::Camera, space_center::Facility};
use std::collections::HashMap;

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

/// Pick against one presented camera. Resolve the frontmost triangle before
/// filtering destinations, so unrelated geometry can occlude the editor.
#[cfg_attr(not(test), allow(dead_code))] // Pending window-event wiring in main.rs.
pub fn editor_hit(
    owners: &HashMap<i64, Facility>,
    draws: &[PreparedDraw],
    camera: &Camera,
    point: [f32; 2],
    extent: [f32; 2],
) -> Option<Facility> {
    if !camera.enabled
        || !camera.active_in_hierarchy
        || !extent.iter().all(|v| v.is_finite())
        || !(0.0..extent[0]).contains(&point[0])
        || !(0.0..extent[1]).contains(&point[1])
    {
        return None;
    }
    let x = 2.0 * f64::from(point[0]) / f64::from(extent[0]) - 1.0;
    let y = 1.0 - 2.0 * f64::from(point[1]) / f64::from(extent[1]);
    let mut best_depth = -1.0;
    let mut hit = None;
    for draw in draws {
        if camera.culling_mask & (1_u32 << draw.layer) == 0 {
            continue;
        }
        let Some(mvp) =
            crate::camera::model_view_projection(camera, draw.world_matrix, extent[0] / extent[1])
        else {
            continue;
        };
        let vertex = |index: u32| {
            let [a, b, c] = draw.vertices.get(index as usize)?.pos.map(f64::from);
            let [px, py, z, w] = std::array::from_fn(|i| {
                a * f64::from(mvp[0][i])
                    + b * f64::from(mvp[1][i])
                    + c * f64::from(mvp[2][i])
                    + f64::from(mvp[3][i])
            });
            Some([px - x * w, py - y * w, z, w])
        };
        for triangle in draw.indices.chunks_exact(3) {
            let (Some(a), Some(b), Some(c)) = (
                vertex(triangle[0]),
                vertex(triangle[1]),
                vertex(triangle[2]),
            ) else {
                continue;
            };
            // Barycentric weights at the pointer in homogeneous coordinates.
            // Delay division by w until the hit, so triangles crossing the eye
            // plane do not turn into mirrored targets behind the camera.
            let edge = |p: [f64; 4], q: [f64; 4]| p[0] * q[1] - p[1] * q[0];
            let weights = [edge(b, c), edge(c, a), edge(a, b)];
            let sum = weights.iter().sum::<f64>();
            if sum == 0.0 || weights.iter().any(|v| v * sum < 0.0) {
                continue;
            }
            let interpolate =
                |i: usize| (weights[0] * a[i] + weights[1] * b[i] + weights[2] * c[i]) / sum;
            let w = interpolate(3);
            let depth = interpolate(2) / w;
            if w > 0.0 && (0.0..=1.0).contains(&depth) && depth > best_depth {
                best_depth = depth; // Reversed Z: larger depth is closer.
                hit = owners.get(&draw.game_object_id).copied();
            }
        }
    }
    hit.filter(|facility| facility.active_in_hierarchy && matches!(facility.name, "VAB" | "SPH"))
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
    use ksp_assets::{guid::GuidIndex, scene_graph::matrix, unity::Scene};
    use ksp_render::scene::Vertex;
    use std::{path::Path, sync::Arc};

    fn camera() -> Camera {
        Camera {
            component_id: 1,
            transform_id: 2,
            enabled: true,
            active_in_hierarchy: true,
            orthographic: false,
            orthographic_size: 2.0,
            field_of_view_degrees: 90.0,
            near: 1.0,
            far: 10.0,
            depth: 0.0,
            culling_mask: 1 << 15,
            clear_flags: 2,
            background_color: [0.0; 4],
            world_matrix: matrix([1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [1.0; 3]),
        }
    }

    fn triangle(id: i64, z: f64) -> PreparedDraw {
        let positions = [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.0, 0.5, 0.0]];
        PreparedDraw {
            game_object_id: id,
            mesh_index: 0,
            submesh_index: 0,
            vertices: Arc::new(
                positions
                    .into_iter()
                    .map(|pos| Vertex { pos, uv: [0.0; 2] })
                    .collect(),
            ),
            indices: Arc::new(vec![0, 1, 2]),
            texture_index: 0,
            world_matrix: matrix([2.0, 1.0, z], [0.0, 0.0, 0.0, 1.0], [1.0; 3]),
            layer: 15,
            transparent: false,
        }
    }

    #[test]
    fn editor_hit_returns_the_marker_for_a_transformed_child_triangle() {
        let draws = [triangle(4, 4.0)];
        let mut camera = camera();
        for name in ["VAB", "SPH"] {
            let marker = Facility {
                game_object_id: 3,
                name,
                active_in_hierarchy: true,
            };
            let owners = HashMap::from([(4, marker)]);
            let pick =
                |camera: &Camera, point| editor_hit(&owners, &draws, camera, point, [200.0, 100.0]);
            camera.orthographic = false;
            assert_eq!(pick(&camera, [112.5, 37.5]), Some(marker));
            assert_eq!(pick(&camera, [117.5, 32.5]), None); // Inside bounds but outside triangle.
            camera.orthographic = true;
            assert_eq!(pick(&camera, [125.0, 25.0]), Some(marker));
            assert_eq!(pick(&camera, [111.0, 37.5]), None);
        }
    }

    #[test]
    fn editor_hit_checks_occlusion_before_routing_and_respects_camera_visibility() {
        let mut camera = camera();
        camera.orthographic = true;
        let marker = Facility {
            game_object_id: 3,
            name: "VAB",
            active_in_hierarchy: true,
        };
        let owners = HashMap::from([
            (4, marker),
            (
                5,
                Facility {
                    name: "LaunchPad",
                    game_object_id: 5,
                    ..marker
                },
            ),
        ]);
        let pick = |camera: &Camera, draws: &[PreparedDraw]| {
            editor_hit(&owners, draws, camera, [125.0, 25.0], [200.0, 100.0])
        };
        for blocker in [5, 6] {
            assert_eq!(
                pick(&camera, &[triangle(4, 4.0), triangle(blocker, 2.0)]),
                None
            );
            assert_eq!(
                pick(&camera, &[triangle(blocker, 5.0), triangle(4, 4.0)]),
                Some(marker)
            );
        }
        for z in [-2.0, 0.5, 11.0] {
            assert_eq!(pick(&camera, &[triangle(4, z)]), None);
        }
        assert_eq!(pick(&camera, &[]), None);
        camera.culling_mask = 1;
        assert_eq!(pick(&camera, &[triangle(4, 4.0)]), None);
        camera.culling_mask = u32::MAX;
        camera.enabled = false;
        assert_eq!(pick(&camera, &[triangle(4, 4.0)]), None);
    }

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
