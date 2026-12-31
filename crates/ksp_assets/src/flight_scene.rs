//! Bounded inspection of serialized Unity references and flight input components.
//!
//! This describes scene data only; it does not imply that a component is enabled,
//! instantiated, or handling input at runtime.

use crate::guid::GuidIndex;
use crate::unity::{Document, Scene};
use std::path::Path;
use yaml_rust2::Yaml;

mod camera;
pub use camera::{FlightCameraRig, find_flight_camera_rig};

/// Flight scene content loaded through the same prefab, graph, and mesh loaders
/// used by the client scenes. This represents original serialized scene and
/// render assets only; it does not start simulation or execute behaviour scripts.
pub struct LoadedFlightScene {
    pub assets: crate::SceneAssets,
    pub dependencies: Vec<AssetDependency>,
    index: GuidIndex,
}

impl LoadedFlightScene {
    pub fn camera_rig(&self) -> Result<Option<FlightCameraRig<'_>>, String> {
        find_flight_camera_rig(&self.assets)
    }

    pub fn input_handlers(&self) -> FlightInputSearch<'_> {
        find_flight_input_handlers(&self.assets.documents, Some(&self.index))
    }
}

/// Load an original Unity flight scene and its indexed assets. The scene and
/// asset tree remain caller-selected so game data is never copied into source.
pub fn load_flight_scene(
    scene_path: impl AsRef<Path>,
    asset_root: impl AsRef<Path>,
) -> Result<LoadedFlightScene, String> {
    let scene_path = scene_path.as_ref();
    let asset_root = asset_root.as_ref();
    let source_text = std::fs::read_to_string(scene_path)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let source = Scene::from_documents(
        crate::unity::parse(&source_text).map_err(|error| error.to_string())?,
    )?;
    let index = GuidIndex::scan(asset_root)
        .map_err(|error| format!("{}: {error}", asset_root.display()))?;
    let assets = crate::SceneAssets::try_collect(&source, &index, |_, _| Ok(()))?;
    let dependencies = scene_asset_dependencies(&assets.documents, &index);
    Ok(LoadedFlightScene {
        assets,
        dependencies,
        index,
    })
}

/// The script GUID observed on GameLogic in the original pFlight4 scene.
pub const FLIGHT_INPUT_HANDLER_GUID: &str = "6ef3217df1e0aeefa4cc736a7c238611";

/// A single serialized reference. No transitive traversal is performed.
#[derive(Debug, PartialEq, Eq)]
pub enum UnityReference<'a> {
    Missing,
    Invalid,
    Null,
    Local(i64),
    External {
        file_id: i64,
        guid: &'a str,
        type_id: Option<i64>,
    },
}

/// Parse only the conventional Unity reference fields, without resolving them.
pub fn parse_reference(value: &Yaml) -> UnityReference<'_> {
    if matches!(value, Yaml::BadValue) {
        return UnityReference::Missing;
    }
    let Some(map) = value.as_hash() else {
        return UnityReference::Invalid;
    };
    let Some(file_id) = value["fileID"].as_i64() else {
        return UnityReference::Invalid;
    };
    let guid_key = Yaml::String("guid".into());
    let type_key = Yaml::String("type".into());
    let type_id = if map.contains_key(&type_key) {
        match value["type"].as_i64() {
            Some(id) => Some(id),
            None => return UnityReference::Invalid,
        }
    } else {
        None
    };
    if map.contains_key(&guid_key) {
        let Some(guid) = value["guid"].as_str() else {
            return UnityReference::Invalid;
        };
        if guid.len() != 32 || !guid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return UnityReference::Invalid;
        }
        if file_id == 0 {
            UnityReference::Null
        } else {
            UnityReference::External {
                file_id,
                guid,
                type_id,
            }
        }
    } else if type_id.is_some() {
        UnityReference::Invalid
    } else if file_id == 0 {
        UnityReference::Null
    } else {
        UnityReference::Local(file_id)
    }
}

/// Resolution retains the distinction between absent, invalid, null, dangling,
/// and external references. An asset path does not resolve its internal file ID.
#[derive(Debug)]
pub enum ResolvedReference<'a> {
    Missing,
    Invalid,
    Null,
    Local(&'a Document),
    MissingLocal(i64),
    External {
        file_id: i64,
        guid: &'a str,
        type_id: Option<i64>,
        asset_path: Option<&'a Path>,
    },
}

pub fn resolve_reference<'a>(
    scene: &'a Scene,
    index: Option<&'a GuidIndex>,
    value: &'a Yaml,
) -> ResolvedReference<'a> {
    match parse_reference(value) {
        UnityReference::Missing => ResolvedReference::Missing,
        UnityReference::Invalid => ResolvedReference::Invalid,
        UnityReference::Null => ResolvedReference::Null,
        UnityReference::Local(id) => scene.document(id).map_or(
            ResolvedReference::MissingLocal(id),
            ResolvedReference::Local,
        ),
        UnityReference::External {
            file_id,
            guid,
            type_id,
        } => ResolvedReference::External {
            file_id,
            guid,
            type_id,
            asset_path: index.and_then(|i| i.resolve(guid)),
        },
    }
}

/// A matching serialized component, reached through a GameObject component list.
#[derive(Debug)]
pub struct FlightInputHandler<'a> {
    pub game_object: &'a Document,
    pub component: &'a Document,
    pub script_path: Option<&'a Path>,
}

/// Scan each GameObject and its direct component links once. Unavailable links
/// and scripts are counted, so an empty result need not mean definite absence.
#[derive(Debug, Default)]
pub struct FlightInputSearch<'a> {
    pub handlers: Vec<FlightInputHandler<'a>>,
    pub incomplete_objects: usize,
    pub unresolved_components: usize,
    pub unknown_scripts: usize,
}

pub fn find_flight_input_handlers<'a>(
    scene: &'a Scene,
    index: Option<&'a GuidIndex>,
) -> FlightInputSearch<'a> {
    let mut result = FlightInputSearch::default();
    for object in scene.documents().iter().filter(|d| d.class_id == 1) {
        let Some(components) = object.data["GameObject"]["m_Component"].as_vec() else {
            result.incomplete_objects += 1;
            continue;
        };
        for entry in components {
            let component = match resolve_reference(scene, index, &entry["component"]) {
                ResolvedReference::Local(component) => component,
                _ => {
                    result.unresolved_components += 1;
                    continue;
                }
            };
            if component.class_id != 114 {
                continue;
            }
            match resolve_reference(scene, index, &component.data["MonoBehaviour"]["m_Script"]) {
                ResolvedReference::External {
                    guid, asset_path, ..
                } => {
                    if guid.eq_ignore_ascii_case(FLIGHT_INPUT_HANDLER_GUID) {
                        result.handlers.push(FlightInputHandler {
                            game_object: object,
                            component,
                            script_path: asset_path,
                        });
                    }
                }
                _ => result.unknown_scripts += 1,
            }
        }
    }
    result
}

/// A serialized material, texture, or sprite dependency. An external path only
/// locates the containing asset; its file ID may identify a subasset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetDependency {
    pub source: std::path::PathBuf,
    pub file_id: i64,
    pub guid: String,
    pub asset_path: Option<std::path::PathBuf>,
}

/// Collect external material/texture/sprite references from scene documents and
/// recursively from referenced Unity YAML assets. Missing and binary assets are
/// retained as dependencies, but cannot be traversed as YAML. Cycles are bounded.
pub fn scene_asset_dependencies(scene: &Scene, index: &GuidIndex) -> Vec<AssetDependency> {
    use std::collections::HashSet;
    use std::path::PathBuf;
    let mut result = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = Vec::new();
    for doc in scene.documents() {
        collect_asset_refs(&doc.data, &PathBuf::new(), index, &mut result, &mut pending);
    }
    while let Some(path) = pending.pop() {
        if !visited.insert(path.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(documents) = crate::unity::parse(&text) else {
            continue;
        };
        for doc in documents {
            collect_asset_refs(&doc.data, &path, index, &mut result, &mut pending);
        }
    }
    result
}

fn collect_asset_refs(
    value: &Yaml,
    source: &Path,
    index: &GuidIndex,
    result: &mut Vec<AssetDependency>,
    pending: &mut Vec<std::path::PathBuf>,
) {
    match value {
        Yaml::Hash(map) => {
            for (key, child) in map {
                let name = key.as_str().unwrap_or("").to_ascii_lowercase();
                let relevant = name.contains("material")
                    || name.contains("texture")
                    || name.contains("sprite")
                    || name == "m_texenvs";
                if relevant {
                    collect_dependency_values(child, source, index, result, pending);
                } else {
                    collect_asset_refs(child, source, index, result, pending);
                }
            }
        }
        Yaml::Array(items) => {
            for item in items {
                collect_asset_refs(item, source, index, result, pending);
            }
        }
        _ => {}
    }
}

fn collect_dependency_values(
    value: &Yaml,
    source: &Path,
    index: &GuidIndex,
    result: &mut Vec<AssetDependency>,
    pending: &mut Vec<std::path::PathBuf>,
) {
    if let UnityReference::External { file_id, guid, .. } = parse_reference(value) {
        let path = index.resolve(guid).map(Path::to_path_buf);
        if let Some(path) = &path
            && path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("mat") || s.eq_ignore_ascii_case("asset"))
        {
            pending.push(path.clone());
        }
        result.push(AssetDependency {
            source: source.to_path_buf(),
            file_id,
            guid: guid.to_owned(),
            asset_path: path,
        });
        return;
    }
    match value {
        Yaml::Hash(map) => {
            for (_, child) in map {
                collect_dependency_values(child, source, index, result, pending);
            }
        }
        Yaml::Array(items) => {
            for child in items {
                collect_dependency_values(child, source, index, result, pending);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unity;
    use yaml_rust2::YamlLoader;

    fn yaml(s: &str) -> Yaml {
        YamlLoader::load_from_str(s).unwrap().remove(0)
    }

    #[test]
    fn resolves_material_texture_and_sprite_dependencies() {
        let dir = std::env::temp_dir().join(format!("ksp-deps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let material = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let texture = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let sprite = "cccccccccccccccccccccccccccccccc";
        std::fs::write(dir.join("a.mat.meta"), format!("guid: {material}\n")).unwrap();
        std::fs::write(dir.join("t.png.meta"), format!("guid: {texture}\n")).unwrap();
        std::fs::write(dir.join("a.mat"), format!("--- !u!21 &2100000\nMaterial:\n  m_SavedProperties:\n    m_TexEnvs:\n    - _MainTex:\n        m_Texture: {{fileID: 2800000, guid: {texture}, type: 3}}\n    - _DetailTex:\n        m_Texture: {{fileID: 2800001, guid: {texture}, type: 3}}\n")).unwrap();
        let text = format!(
            "--- !u!23 &1\nMeshRenderer:\n  m_Materials:\n  - {{fileID: 2100000, guid: {material}, type: 2}}\n  m_Sprite: {{fileID: 21300000, guid: {sprite}, type: 3}}\n"
        );
        let scene = Scene::from_documents(unity::parse(&text).unwrap()).unwrap();
        let index = GuidIndex::scan(&dir).unwrap();
        let deps = scene_asset_dependencies(&scene, &index);
        assert_eq!(deps.len(), 4);
        let material_texture_refs: Vec<_> = deps
            .iter()
            .filter(|d| d.guid == texture && d.source == dir.join("a.mat"))
            .collect();
        assert_eq!(material_texture_refs.len(), 2);
        assert!(material_texture_refs.iter().any(|d| d.file_id == 2800000));
        assert!(material_texture_refs.iter().any(|d| d.file_id == 2800001));
        assert!(
            deps.iter()
                .any(|d| d.guid == sprite && d.asset_path.is_none())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn original_menu_materials_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let root = root.join("Assets");
        let Ok(input) = std::fs::read_to_string(root.join("_Scenes/kspMainMenu.unity")) else {
            return;
        };
        let index = GuidIndex::scan(root).unwrap();
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let dependencies = scene_asset_dependencies(&scene, &index);
        assert!(
            dependencies
                .iter()
                .any(|d| d.guid == "5fbb009b3dca21641b02efb540d3c71d" && d.asset_path.is_some())
        );
        assert!(dependencies.iter().any(|d| {
            d.asset_path
                .as_ref()
                .is_some_and(|p| p.ends_with("NewMunSurfaceMapDiffuse.png"))
        }));
    }

    #[test]
    fn typed_references_and_resolution() {
        let scene =
            Scene::from_documents(unity::parse("--- !u!1 &2\nGameObject: {}\n").unwrap()).unwrap();
        assert_eq!(parse_reference(&Yaml::BadValue), UnityReference::Missing);
        assert_eq!(parse_reference(&yaml("null")), UnityReference::Invalid);
        assert_eq!(parse_reference(&yaml("{fileID: 0}")), UnityReference::Null);
        assert_eq!(
            parse_reference(&yaml("{fileID: -2}")),
            UnityReference::Local(-2)
        );
        assert_eq!(
            parse_reference(&yaml("{fileID: 1, guid: bad}")),
            UnityReference::Invalid
        );
        assert!(matches!(
            resolve_reference(&scene, None, &yaml("{fileID: 2}")),
            ResolvedReference::Local(_)
        ));
        assert!(matches!(
            resolve_reference(&scene, None, &yaml("{fileID: 99}")),
            ResolvedReference::MissingLocal(99)
        ));
        assert!(matches!(
            resolve_reference(
                &scene,
                None,
                &yaml("{fileID: 2, guid: 6ef3217df1e0aeefa4cc736a7c238611, type: 3}")
            ),
            ResolvedReference::External {
                asset_path: None,
                ..
            }
        ));
    }

    #[test]
    fn identifies_only_linked_matching_scripts_and_reports_gaps() {
        let input = "--- !u!1 &2\nGameObject:\n  m_Name: GameLogic\n  m_Component:\n  - component: {fileID: 50}\n  - component: {fileID: 99}\n  - component: {fileID: 51}\n--- !u!114 &50\nMonoBehaviour:\n  m_Script: {fileID: 11500000, guid: 6EF3217DF1E0AEEFA4CC736A7C238611, type: 3}\n--- !u!114 &51\nMonoBehaviour: {}\n--- !u!1 &3\nGameObject: {}\n";
        let scene = Scene::from_documents(unity::parse(input).unwrap()).unwrap();
        let result = find_flight_input_handlers(&scene, None);
        assert_eq!(result.handlers.len(), 1);
        assert_eq!(result.handlers[0].game_object.file_id, 2);
        assert_eq!(result.handlers[0].component.file_id, 50);
        assert_eq!(result.unresolved_components, 1);
        assert_eq!(result.unknown_scripts, 1);
        assert_eq!(result.incomplete_objects, 1);
    }

    /// Set both paths explicitly to run against a local, authorized asset tree.
    #[test]
    fn actual_scene_when_explicitly_provided() {
        let (Some(scene_path), Some(asset_root)) = (
            std::env::var_os("KSP_FLIGHT_SCENE"),
            std::env::var_os("KSP_FLIGHT_ASSET_ROOT"),
        ) else {
            return;
        };
        let loaded = load_flight_scene(scene_path, asset_root).unwrap();
        let result = loaded.input_handlers();
        let handler = result
            .handlers
            .iter()
            .find(|h| h.game_object.data["GameObject"]["m_Name"].as_str() == Some("GameLogic"))
            .expect("GameLogic flight input handler");
        assert_eq!(
            handler.game_object.data["GameObject"]["m_Name"].as_str(),
            Some("GameLogic")
        );
        assert!(!loaded.assets.graph.nodes.is_empty());
        assert!(!loaded.assets.cameras.is_empty());
        assert_eq!(
            handler
                .script_path
                .and_then(Path::file_name)
                .and_then(|n| n.to_str()),
            Some("FlightInputHandler.cs")
        );
    }
}
