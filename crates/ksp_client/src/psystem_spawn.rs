//! Load the original PSystemSpawn Unity scene and retain its real scene assets.
//!
//! This exposes serialized objects, camera data, and loader diagnostics only;
//! it does not create celestial bodies or run a simulation.

use std::path::Path;

use ksp_assets::{SceneAssets, guid::GuidIndex, unity::Scene};
use yaml_rust2::Yaml;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceIssue {
    MissingExternalAsset {
        document_id: i64,
        file_id: i64,
        guid: String,
    },
    MissingLocalDocument {
        document_id: i64,
        file_id: i64,
    },
}

#[derive(Debug)]
pub struct PSystemSpawn {
    /// Expanded original scene and data decoded by the shared KSP loaders.
    pub assets: SceneAssets,
    /// Serialized references that could not be resolved against the loaded scene
    /// and the caller-provided original Assets tree.
    pub reference_issues: Vec<ReferenceIssue>,
}

/// Load PSystemSpawn from an original scene file and its corresponding Assets tree.
///
/// Prefab expansion, scene graph construction, camera extraction, and active mesh
/// loading are delegated to `SceneAssets::try_collect`; this loader does not
/// synthesize or simulate celestial content.
pub fn load_psystem_spawn(
    scene_path: impl AsRef<Path>,
    asset_root: impl AsRef<Path>,
) -> Result<PSystemSpawn, String> {
    let scene_path = scene_path.as_ref();
    let asset_root = asset_root.as_ref();
    let text = std::fs::read_to_string(scene_path)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let source = Scene::from_documents(
        ksp_assets::unity::parse_as(&text, "PSystemSpawn.unity")
            .map_err(|error| format!("{}: {error}", scene_path.display()))?,
    )?;
    let index = GuidIndex::scan(asset_root)
        .map_err(|error| format!("{}: {error}", asset_root.display()))?;
    let assets = SceneAssets::try_collect(&source, &index, |_, _| Ok(()))
        .map_err(|error| format!("PSystemSpawn asset loading failed: {error}"))?;
    let reference_issues = inspect_references(&assets.documents, &index);
    Ok(PSystemSpawn {
        assets,
        reference_issues,
    })
}

fn inspect_references(scene: &Scene, index: &GuidIndex) -> Vec<ReferenceIssue> {
    let mut issues = Vec::new();
    for document in scene.documents() {
        visit_references(&document.data, document.file_id, scene, index, &mut issues);
    }
    issues
}

fn visit_references(
    value: &Yaml,
    document_id: i64,
    scene: &Scene,
    index: &GuidIndex,
    issues: &mut Vec<ReferenceIssue>,
) {
    match value {
        Yaml::Hash(mapping) => {
            if let Some(file_id) = value["fileID"].as_i64().filter(|id| *id != 0) {
                match value["guid"].as_str() {
                    Some(guid) if index.resolve(guid).is_none() => {
                        issues.push(ReferenceIssue::MissingExternalAsset {
                            document_id,
                            file_id,
                            guid: guid.to_owned(),
                        });
                    }
                    None if scene.document(file_id).is_none() => {
                        issues.push(ReferenceIssue::MissingLocalDocument {
                            document_id,
                            file_id,
                        });
                    }
                    _ => {}
                }
            }
            for child in mapping.values() {
                visit_references(child, document_id, scene, index, issues);
            }
        }
        Yaml::Array(items) => {
            for child in items {
                visit_references(child, document_id, scene, index, issues);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_original_psystem_spawn_objects_and_cameras() {
        let Some(root) = ksp_assets::install_root() else {
            eprintln!("SKIP: KSP install/export is unavailable");
            return;
        };
        let assets_root = root.join("Assets");
        let scene_path = assets_root.join("_Scenes/PSystemSpawn.unity");
        let loaded = load_psystem_spawn(&scene_path, &assets_root)
            .unwrap_or_else(|error| panic!("cannot load original PSystemSpawn: {error}"));

        assert!(!loaded.assets.documents.documents().is_empty());
        assert!(!loaded.assets.graph.nodes.is_empty());
        assert!(
            loaded
                .assets
                .graph
                .nodes
                .iter()
                .any(|node| !node.name.trim().is_empty()),
            "loaded scene should retain names from original GameObjects"
        );
        assert!(
            !loaded.assets.cameras.is_empty(),
            "original PSystemSpawn camera data should be available through the scene loader"
        );
        assert!(loaded.assets.cameras.iter().all(|camera| {
            loaded
                .assets
                .graph
                .nodes
                .iter()
                .any(|node| node.cameras.contains(&camera.component_id))
        }));
    }
}
