//! Load the original Settings scene and the prefab it actually references.

use std::{error::Error, fmt, path::PathBuf};

use ksp_assets::{guid::GuidIndex, prefab, unity::Scene};

const SETTINGS_SCENE: &str = "_Scenes/kspsettings.unity";
const SETTINGS_SCREEN_SCRIPT_GUID: &str = "e03d50269f151b21ef359127143be171";

#[derive(Debug)]
pub enum SettingsSceneError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse(String),
    MissingSpawnerPrefabReference,
    MissingDependency {
        owner: String,
        field: &'static str,
        expected_type: &'static str,
        evidence: String,
    },
}

impl fmt::Display for SettingsSceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Parse(message) => write!(f, "Settings scene parse failed: {message}"),
            Self::MissingSpawnerPrefabReference => write!(
                f,
                "kspsettings.unity SettingsSpawner has no serialized prefab reference"
            ),
            Self::MissingDependency {
                owner,
                field,
                expected_type,
                evidence,
            } => write!(
                f,
                "missing Settings dependency: {owner}.{field} ({expected_type}): {evidence}"
            ),
        }
    }
}

impl Error for SettingsSceneError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSettingsDependency {
    pub owner: String,
    pub field: &'static str,
    pub expected_type: &'static str,
    pub evidence: String,
}

/// Original scene and the expanded source prefab loaded from its serialized spawner reference.
/// A missing downstream setup reference is reported without discarding either original source.
#[derive(Debug)]
pub struct SettingsScene {
    pub source_scene: Scene,
    pub screen_prefab: Scene,
    pub screen_prefab_path: PathBuf,
    pub blocker: Option<MissingSettingsDependency>,
}

pub fn load_settings_source(assets_root: PathBuf) -> Result<SettingsScene, SettingsSceneError> {
    let scene_path = assets_root.join(SETTINGS_SCENE);
    let text = std::fs::read_to_string(&scene_path).map_err(|source| SettingsSceneError::Io {
        path: scene_path,
        source,
    })?;
    let source_scene = Scene::from_documents(
        ksp_assets::unity::parse_as(&text, "kspsettings.unity")
            .map_err(|error| SettingsSceneError::Parse(error.to_string()))?,
    )
    .map_err(SettingsSceneError::Parse)?;
    let index = GuidIndex::scan(&assets_root).map_err(|error| {
        SettingsSceneError::Parse(format!("cannot index {}: {error}", assets_root.display()))
    })?;

    let spawner = source_scene
        .documents()
        .iter()
        .find(|doc| {
            doc.class_id == 114
                && doc.data["MonoBehaviour"]["prefabs"]
                    .as_vec()
                    .is_some_and(|items| !items.is_empty())
        })
        .ok_or(SettingsSceneError::MissingSpawnerPrefabReference)?;
    let prefab_reference = &spawner.data["MonoBehaviour"]["prefabs"][0]["prefab"];
    let guid = prefab_reference["guid"]
        .as_str()
        .ok_or(SettingsSceneError::MissingSpawnerPrefabReference)?;
    let screen_prefab_path = index
        .resolve(guid)
        .ok_or_else(|| SettingsSceneError::MissingDependency {
            owner: "kspsettings.unity/SettingsSpawner".into(),
            field: "prefabs[0].prefab",
            expected_type: "SettingsScreen prefab",
            evidence: format!("source GUID {guid} is absent from the Assets GUID index"),
        })?
        .to_path_buf();
    let prefab_text =
        std::fs::read_to_string(&screen_prefab_path).map_err(|source| SettingsSceneError::Io {
            path: screen_prefab_path.clone(),
            source,
        })?;
    let source_prefab = Scene::from_documents(
        ksp_assets::unity::parse_as(&prefab_text, "SettingsScreen.prefab")
            .map_err(|error| SettingsSceneError::Parse(error.to_string()))?,
    )
    .map_err(SettingsSceneError::Parse)?;
    let screen_prefab = prefab::expand(&source_prefab, |dependency_guid| {
        let dependency_path = index
            .resolve(dependency_guid)
            .ok_or_else(|| format!("unresolved source GUID {dependency_guid}"))?;
        std::fs::read_to_string(dependency_path)
            .map_err(|error| format!("{}: {error}", dependency_path.display()))
    })
    .map_err(SettingsSceneError::Parse)?;

    let settings_screen = screen_prefab.documents().iter().find(|doc| {
        doc.class_id == 114
            && doc.data["MonoBehaviour"]["m_Script"]["guid"]
                .as_str()
                .is_some_and(|script_guid| {
                    script_guid.eq_ignore_ascii_case(SETTINGS_SCREEN_SCRIPT_GUID)
                })
    });
    let blocker = match settings_screen {
        None => Some(MissingSettingsDependency {
            owner: screen_prefab_path.display().to_string(),
            field: "component",
            expected_type: "KSP.UI.Screens.Settings.SettingsScreen",
            evidence: format!(
                "script GUID {SETTINGS_SCREEN_SCRIPT_GUID} was not found in the expanded original prefab"
            ),
        }),
        Some(component)
            if component.data["MonoBehaviour"]["setupPrefab"].is_badvalue()
                || component.data["MonoBehaviour"]["setupPrefab"].is_null() =>
        {
            Some(MissingSettingsDependency {
                owner: format!("{}::SettingsScreen", screen_prefab_path.display()),
                field: "setupPrefab",
                expected_type: "SettingsScreenSetup prefab reference",
                evidence: format!(
                    "component document {} serializes canvas and canvasName but no setupPrefab reference; SettingsSetup.prefab may exist as a separate asset, but the original expanded SettingsScreen prefab tree does not link it",
                    component.file_id
                ),
            })
        }
        Some(_) => None,
    };

    Ok(SettingsScene {
        source_scene,
        screen_prefab,
        screen_prefab_path,
        blocker,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_original_settings_scene_and_expands_its_serialized_screen_prefab() {
        let Some(install_root) = ksp_assets::install_root() else {
            return;
        };
        let loaded = load_settings_source(install_root.join("Assets"))
            .expect("original Settings scene and referenced prefab must load");

        assert!(
            loaded
                .source_scene
                .documents()
                .iter()
                .any(|doc| doc.class_id == 1
                    && doc.data["GameObject"]["m_Name"].as_str() == Some("SettingsSpawner"))
        );
        assert!(
            loaded
                .screen_prefab_path
                .ends_with("GameObject/SettingsScreen.prefab")
        );
        assert!(loaded.screen_prefab.documents().iter().any(|doc| {
            doc.class_id == 114
                && doc.data["MonoBehaviour"]["m_Script"]["guid"]
                    .as_str()
                    .is_some_and(|guid| guid.eq_ignore_ascii_case(SETTINGS_SCREEN_SCRIPT_GUID))
        }));
        let blocker = loaded
            .blocker
            .expect("real source should expose the missing setupPrefab reference");
        assert_eq!(blocker.field, "setupPrefab");
        assert_eq!(
            blocker.expected_type,
            "SettingsScreenSetup prefab reference"
        );
        assert!(blocker.evidence.contains("no setupPrefab reference"));
        assert!(blocker.evidence.contains("may exist as a separate asset"));
        assert!(blocker.evidence.contains("does not link it"));
    }
}
