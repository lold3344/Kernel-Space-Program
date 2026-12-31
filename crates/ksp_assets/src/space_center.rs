use crate::{scene_graph::SceneGraph, unity::Scene};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facility {
    pub game_object_id: i64,
    pub name: &'static str,
    pub active_in_hierarchy: bool,
}

const FACILITY_NAMES: [&str; 8] = [
    "Administration",
    "AstronautComplex",
    "LaunchPad",
    "MissionControl",
    "RnD",
    "Runway",
    "SPH",
    "VAB",
];

/// Extracts the named building targets represented directly in spaceCenter.unity.
/// Facility meshes may be supplied by runtime content, so this does not synthesize them.
pub fn facilities(scene: &Scene, graph: &SceneGraph) -> Vec<Facility> {
    graph
        .nodes
        .iter()
        .filter_map(|node| {
            let name = FACILITY_NAMES
                .iter()
                .copied()
                .find(|name| node.name == *name)?;
            scene.document(node.game_object_id)?;
            Some(Facility {
                game_object_id: node.game_object_id,
                name,
                active_in_hierarchy: node.active_in_hierarchy,
            })
        })
        .collect()
}

/// Maps active GameObjects to the nearest facility in their ancestry (including
/// themselves). A marker can own a mesh on a child without being a mesh itself.
pub fn active_facility_owners(scene: &Scene, graph: &SceneGraph) -> HashMap<i64, Facility> {
    let markers: HashMap<_, _> = facilities(scene, graph)
        .into_iter()
        .filter(|facility| facility.active_in_hierarchy)
        .map(|facility| (facility.game_object_id, facility))
        .collect();
    let mut children = HashMap::new();
    let mut pending = Vec::new();
    for node in graph.nodes.iter().filter(|node| node.active_in_hierarchy) {
        if let Some(parent) = node.parent {
            children.entry(parent).or_insert_with(Vec::new).push(node);
        } else {
            pending.push((node, None));
        }
    }
    let mut owners = HashMap::new();
    while let Some((node, inherited)) = pending.pop() {
        let owner = markers.get(&node.game_object_id).copied().or(inherited);
        if let Some(facility) = owner {
            owners.insert(node.game_object_id, facility);
        }
        if let Some(descendants) = children.remove(&node.transform_id) {
            pending.extend(descendants.into_iter().map(|child| (child, owner)));
        }
    }
    owners
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unity;

    #[test]
    fn active_mesh_owners_follow_transform_ids_and_nearest_marker() {
        let mut text = String::new();
        for (id, name, parent) in [
            (1, "Wall", 12),
            (2, "VAB", 13),
            (3, "KSC", 0),
            (4, "LaunchPad", 12),
            (5, "Floor", 14),
            (6, "VAB sign", 13),
        ] {
            let transform = id + 10;
            text += &format!(
                "--- !u!1 &{id}
GameObject:
  m_Name: {name}
  m_IsActive: 1
  m_Component: [{{component: {{fileID: {transform}}}}}]
--- !u!4 &{transform}
Transform:
  m_GameObject: {{fileID: {id}}}
  m_Father: {{fileID: {parent}}}
  m_LocalPosition: {{x: 0, y: 0, z: 0}}
  m_LocalRotation: {{x: 0, y: 0, z: 0, w: 1}}
  m_LocalScale: {{x: 1, y: 1, z: 1}}
"
            );
        }
        let scene = Scene::from_documents(unity::parse(&text).unwrap()).unwrap();
        let mut graph = SceneGraph::from_scene(&scene).unwrap();
        let owners = active_facility_owners(&scene, &graph);
        assert_eq!(owners.len(), 4);
        assert_eq!(owners[&1].game_object_id, 2);
        assert_eq!(owners[&2].name, "VAB");
        assert_eq!(owners[&5].game_object_id, 4);
        graph.set_active(2, false).unwrap();
        assert!(active_facility_owners(&scene, &graph).is_empty());
    }

    #[test]
    fn extracts_original_space_center_facility_targets_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let path = root.join("Assets/_Scenes/spaceCenter.unity");
        let Ok(input) = std::fs::read_to_string(path) else {
            return;
        };
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let graph = SceneGraph::from_scene(&scene).unwrap();
        let facilities = facilities(&scene, &graph);
        for name in FACILITY_NAMES {
            assert!(
                facilities.iter().any(|facility| facility.name == name),
                "missing original space center facility {name}"
            );
        }
        assert!(
            facilities
                .iter()
                .all(|facility| facility.active_in_hierarchy)
        );
    }
}
