//! Bounded inspection of serialized Unity references and flight input components.
//!
//! This describes scene data only; it does not imply that a component is enabled,
//! instantiated, or handling input at runtime.

use crate::guid::GuidIndex;
use crate::unity::{Document, Scene};
use std::path::Path;
use yaml_rust2::Yaml;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unity;
    use yaml_rust2::YamlLoader;

    fn yaml(s: &str) -> Yaml {
        YamlLoader::load_from_str(s).unwrap().remove(0)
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
        let scene = Scene::from_documents(
            unity::parse(&std::fs::read_to_string(scene_path).unwrap()).unwrap(),
        )
        .unwrap();
        let index = GuidIndex::scan(asset_root).unwrap();
        let result = find_flight_input_handlers(&scene, Some(&index));
        let handler = result
            .handlers
            .iter()
            .find(|h| h.game_object.file_id == 2 && h.component.file_id == 50)
            .expect("GameLogic component 50");
        assert_eq!(
            handler.game_object.data["GameObject"]["m_Name"].as_str(),
            Some("GameLogic")
        );
        assert_eq!(
            handler
                .script_path
                .and_then(Path::file_name)
                .and_then(|n| n.to_str()),
            Some("FlightInputHandler.cs")
        );
    }
}
