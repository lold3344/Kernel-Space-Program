use super::{UnityReference, parse_reference};
use crate::SceneAssets;
use crate::scene_graph::{Camera, Node};

// FlightCamera.cs.meta in the export containing PSystemSpawn and pFlight4.
const FLIGHT_CAMERA_GUID: &str = "7f2c7fbd9c103499861e4274b942d1a4";

#[derive(Debug)]
pub struct FlightCameraRig<'a> {
    pub controller_id: i64,
    pub transform: &'a Node,
    /// Enabled, active cameras on the controller or its direct children, in scene depth order.
    pub cameras: Vec<&'a Camera>,
}

/// Find the unique active, enabled FlightCamera controller in one collected scene.
/// The original rig is in PSystemSpawn, not pFlight4. Never infer it from camera
/// depth, name or tag. A controller without enabled cameras still has a transform.
pub fn find_flight_camera_rig(assets: &SceneAssets) -> Result<Option<FlightCameraRig<'_>>, String> {
    let mut selected = None;
    for node in assets.graph.nodes.iter().filter(|n| n.active_in_hierarchy) {
        let components = assets
            .documents
            .game_object_components(node.game_object_id)
            .ok_or_else(|| format!("missing components for GameObject {}", node.game_object_id))?;
        for component in components
            .into_iter()
            .flatten()
            .filter(|c| c.class_id == 114)
        {
            let data = &component.data["MonoBehaviour"];
            if !matches!(parse_reference(&data["m_Script"]), UnityReference::External {
                file_id: 11500000, guid, ..
            } if guid.eq_ignore_ascii_case(FLIGHT_CAMERA_GUID))
            {
                continue;
            }
            let id = component.file_id;
            if parse_reference(&data["m_GameObject"]) != UnityReference::Local(node.game_object_id)
            {
                return Err(format!("FlightCamera {id}: inconsistent GameObject"));
            }
            match data["m_Enabled"].as_i64() {
                Some(0) => continue,
                Some(1) => {}
                _ => return Err(format!("FlightCamera {id}: invalid m_Enabled")),
            }
            if let Some((other, _)) = selected {
                return Err(format!(
                    "ambiguous FlightCamera controllers {other} and {id}"
                ));
            }
            selected = Some((id, node));
        }
    }
    let Some((controller_id, transform)) = selected else {
        return Ok(None);
    };
    let cameras = assets
        .cameras
        .iter()
        .filter(|camera| {
            camera.enabled
                && camera.active_in_hierarchy
                && assets.graph.nodes.iter().any(|node| {
                    (node.transform_id == transform.transform_id
                        || node.parent == Some(transform.transform_id))
                        && node.active_in_hierarchy
                        && node.transform_id == camera.transform_id
                        && node.cameras.contains(&camera.component_id)
                })
        })
        .collect();
    Ok(Some(FlightCameraRig {
        controller_id,
        transform,
        cameras,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{guid::GuidIndex, unity};

    fn assets(text: &str) -> SceneAssets {
        let scene = unity::Scene::from_documents(unity::parse(text).unwrap()).unwrap();
        SceneAssets::collect(&scene, &GuidIndex::default(), |_, _| {}).unwrap()
    }

    fn object(id: i64, parent: i64, component: &str) -> String {
        let transform = id + 100;
        let component_id = id + 200;
        format!(
            "--- !u!1 &{id}
GameObject:
  m_IsActive: 1
  m_Component:
  - component: {{fileID: {transform}}}
  - component: {{fileID: {component_id}}}
--- !u!4 &{transform}
Transform:
  m_GameObject: {{fileID: {id}}}
  m_Father: {{fileID: {parent}}}
  m_LocalPosition: {{x: 0, y: 0, z: 0}}
  m_LocalRotation: {{x: 0, y: 0, z: 0, w: 1}}
  m_LocalScale: {{x: 1, y: 1, z: 1}}
--- !u!{component_class} &{component_id}
{component}
  m_GameObject: {{fileID: {id}}}
",
            component_class = if component.starts_with("Camera:") {
                20
            } else {
                114
            }
        )
    }

    fn controller(id: i64) -> String {
        object(
            id,
            0,
            &format!(
                "MonoBehaviour:
  m_Enabled: 1
  m_Script: {{fileID: 11500000, guid: {FLIGHT_CAMERA_GUID}, type: 3}}"
            ),
        )
    }

    fn camera(id: i64, parent: i64, depth: i64) -> String {
        object(
            id,
            parent,
            &format!(
                "Camera:
  m_Enabled: 1
  m_Depth: {depth}
  near clip plane: 1
  far clip plane: 10
  orthographic: 0
  orthographic size: 1
  field of view: 60
  m_CullingMask: {{m_Bits: 1}}
  m_ClearFlags: 1
  m_BackGroundColor: {{r: 0, g: 0, b: 0, a: 1}}"
            ),
        )
    }

    #[test]
    fn only_active_rig_children_in_depth_order() {
        let mut scene = assets(
            &(controller(1)
                + &camera(2, 101, 3)
                + &camera(3, 101, 1)
                + &camera(4, 0, 10)
                + &camera(5, 101, 2).replace("m_Enabled: 1", "m_Enabled: 0")),
        );
        let rig = find_flight_camera_rig(&scene).unwrap().unwrap();
        assert_eq!(rig.transform.transform_id, 101);
        assert_eq!(
            rig.cameras
                .iter()
                .map(|c| c.component_id)
                .collect::<Vec<_>>(),
            [203, 202]
        );
        scene.graph.set_active(1, false).unwrap();
        assert!(find_flight_camera_rig(&scene).unwrap().is_none());
    }

    #[test]
    fn rejects_conflicting_or_mislinked_controllers() {
        let two = controller(1) + &controller(2);
        assert!(
            find_flight_camera_rig(&assets(&two))
                .unwrap_err()
                .contains("ambiguous")
        );
        let disabled = two.replacen("m_Enabled: 1", "m_Enabled: 0", 1);
        assert_eq!(
            find_flight_camera_rig(&assets(&disabled))
                .unwrap()
                .unwrap()
                .controller_id,
            202
        );
        let bad = controller(1);
        let (head, _) = bad.rsplit_once("  m_GameObject:").unwrap();
        let scene = assets(&format!("{head}  m_GameObject: {{fileID: 2}}\n"));
        assert!(
            find_flight_camera_rig(&scene)
                .unwrap_err()
                .contains("inconsistent GameObject")
        );
    }

    #[test]
    #[ignore = "requires KSP_DIR with original PSystemSpawn and pFlight4 scenes"]
    fn exported_flight_rig_belongs_to_psystem_spawn() {
        let root = crate::install_root().expect("set KSP_DIR").join("Assets");
        let index = GuidIndex::scan(&root).unwrap();
        let load = |name: &str| {
            let text = std::fs::read_to_string(root.join("_Scenes").join(name)).unwrap();
            let scene = unity::Scene::from_documents(unity::parse(&text).unwrap()).unwrap();
            SceneAssets::collect(&scene, &index, |_, _| {}).unwrap()
        };
        let flight = load("pFlight4.unity");
        assert!(
            flight
                .cameras
                .iter()
                .any(|c| c.enabled && c.active_in_hierarchy)
        );
        assert!(find_flight_camera_rig(&flight).unwrap().is_none());
        let spawn = load("PSystemSpawn.unity");
        let rig = find_flight_camera_rig(&spawn).unwrap().unwrap();
        assert_eq!(rig.transform.name, "Camera LocalSpace");
        let [camera] = rig.cameras.as_slice() else {
            panic!("expected one enabled rig camera")
        };
        assert!(
            spawn
                .graph
                .nodes
                .iter()
                .any(|n| n.transform_id == camera.transform_id && n.name == "Camera 01")
        );
    }
}
