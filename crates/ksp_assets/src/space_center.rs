use crate::{scene_graph::SceneGraph, unity::Scene};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unity;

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
