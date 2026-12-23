//! Read-only inventory of the original Tracking Station scene and its spawner prefab links.

use std::path::{Path, PathBuf};

use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    unity::{Document, Scene},
};

pub const TRACKING_STATION_SCENE: &str = "trackingStation.unity";
pub const TRACKING_STATION_SPAWNER: &str = "TrackingStationSpawner";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefabReference {
    pub guid: String,
    pub file_id: i64,
    pub asset_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneInventoryEntry {
    pub name: String,
    pub game_object_id: i64,
    pub active_in_hierarchy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackingStationAudit {
    pub scene_path: PathBuf,
    pub resolved_prefabs: Vec<PrefabReference>,
    pub missing_prefab_guids: Vec<String>,
    pub inventory: Vec<SceneInventoryEntry>,
}

/// Load and audit the original scene using the production Unity, GUID, and prefab loaders.
pub fn load_tracking_station_audit(
    scene_path: impl AsRef<Path>,
    asset_root: impl AsRef<Path>,
) -> Result<TrackingStationAudit, String> {
    let scene_path = scene_path.as_ref();
    let asset_root = asset_root.as_ref();
    if scene_path.file_name().and_then(|name| name.to_str()) != Some(TRACKING_STATION_SCENE) {
        return Err(format!(
            "expected original scene filename {TRACKING_STATION_SCENE}, got {}",
            scene_path.display()
        ));
    }

    let source = std::fs::read_to_string(scene_path)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let scene = Scene::from_documents(
        ksp_assets::unity::parse(&source).map_err(|error| error.to_string())?,
    )?;
    let index = GuidIndex::scan(asset_root)
        .map_err(|error| format!("{}: {error}", asset_root.display()))?;
    let behaviour = find_spawner(&scene)?;
    let (resolved_prefabs, missing_prefab_guids) = prefab_references(behaviour, &index)?;
    let assets = SceneAssets::try_collect(&scene, &index, |_, _| Ok(()))?;

    let mut inventory = assets
        .graph
        .nodes
        .into_iter()
        .map(|node| SceneInventoryEntry {
            name: node.name,
            game_object_id: node.game_object_id,
            active_in_hierarchy: node.active_in_hierarchy,
        })
        .collect::<Vec<_>>();
    inventory.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then(left.game_object_id.cmp(&right.game_object_id))
    });

    Ok(TrackingStationAudit {
        scene_path: scene_path.to_path_buf(),
        resolved_prefabs,
        missing_prefab_guids,
        inventory,
    })
}

fn find_spawner<'a>(scene: &'a Scene) -> Result<&'a Document, String> {
    let mut matches = scene.documents().iter().filter(|document| {
        document.class_id == 1
            && document.data["GameObject"]["m_Name"].as_str() == Some(TRACKING_STATION_SPAWNER)
    });
    let object = matches
        .next()
        .ok_or_else(|| format!("{TRACKING_STATION_SPAWNER} was not found in the scene"))?;
    if matches.next().is_some() {
        return Err(format!("multiple {TRACKING_STATION_SPAWNER} objects found"));
    }
    let components = object.data["GameObject"]["m_Component"]
        .as_vec()
        .ok_or_else(|| format!("{TRACKING_STATION_SPAWNER} has no component list"))?;
    let behaviour = components
        .iter()
        .filter_map(|entry| {
            let id = entry["component"]["fileID"].as_i64()?;
            scene.document(id)
        })
        .find(|component| {
            component.class_id == 114
                && component.data["MonoBehaviour"]["prefabs"]
                    .as_vec()
                    .is_some()
        })
        .ok_or_else(|| format!("{TRACKING_STATION_SPAWNER} has no prefab spawner component"))?;
    Ok(behaviour)
}

fn prefab_references(
    behaviour: &Document,
    index: &GuidIndex,
) -> Result<(Vec<PrefabReference>, Vec<String>), String> {
    let entries = behaviour.data["MonoBehaviour"]["prefabs"]
        .as_vec()
        .ok_or_else(|| "TrackingStationSpawner.prefabs is not an array".to_owned())?;
    let mut resolved = Vec::new();
    let mut missing = Vec::new();
    for entry in entries {
        let reference = &entry["prefab"];
        let file_id = reference["fileID"]
            .as_i64()
            .ok_or_else(|| "TrackingStationSpawner contains an invalid prefab fileID".to_owned())?;
        let guid = reference["guid"]
            .as_str()
            .ok_or_else(|| "TrackingStationSpawner contains a prefab without a GUID".to_owned())?;
        match index.resolve(guid) {
            Some(asset_path) => resolved.push(PrefabReference {
                guid: guid.to_ascii_lowercase(),
                file_id,
                asset_path: Some(asset_path.to_path_buf()),
            }),
            None => missing.push(guid.to_ascii_lowercase()),
        }
    }
    resolved.sort_by(|left, right| {
        left.guid
            .cmp(&right.guid)
            .then(left.file_id.cmp(&right.file_id))
    });
    missing.sort();
    Ok((resolved, missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_tracking_station_has_deterministic_loader_inventory() {
        let root = Path::new("C:/MGames/In Development/Kerbal Space Program/Assets");
        if !root.is_dir() {
            eprintln!(
                "Original KSP assets unavailable at {}; audit skipped",
                root.display()
            );
            return;
        }
        let scene_path = root.join("_Scenes").join(TRACKING_STATION_SCENE);
        let first = load_tracking_station_audit(&scene_path, root).unwrap();
        let second = load_tracking_station_audit(&scene_path, root).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.scene_path, scene_path);
        assert_eq!(first.missing_prefab_guids, Vec::<String>::new());
        assert_eq!(first.resolved_prefabs.len(), 1);
        assert_eq!(
            first.resolved_prefabs[0].guid,
            "fbb467b3b04bcd4488d1be4ebb27bb83"
        );
        assert!(first.resolved_prefabs[0].asset_path.is_some());
        assert_eq!(
            first.inventory,
            vec![
                SceneInventoryEntry {
                    name: "KnowledgeBase".into(),
                    game_object_id: 2,
                    active_in_hierarchy: true,
                },
                SceneInventoryEntry {
                    name: "TrackingStationSpawner".into(),
                    game_object_id: 1,
                    active_in_hierarchy: true,
                },
            ]
        );
    }
}
