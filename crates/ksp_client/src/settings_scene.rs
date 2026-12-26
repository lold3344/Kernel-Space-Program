//! Resolve the standalone Settings scene's serialized canvas spawner.

use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
};

use ksp_assets::{
    guid::GuidIndex,
    prefab,
    unity::{self, Document, Scene},
};
use yaml_rust2::{Yaml, YamlLoader};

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

fn read_asset(path: &Path) -> Result<String, SettingsSceneError> {
    std::fs::read_to_string(path).map_err(|source| SettingsSceneError::Io {
        path: path.to_owned(),
        source,
    })
}

fn parse_scene(text: &str) -> Result<Scene, SettingsSceneError> {
    unity::parse(text)
        .and_then(Scene::from_documents)
        .map_err(SettingsSceneError::Parse)
}

fn script_is(doc: &Document, index: &GuidIndex, name: &str) -> bool {
    doc.class_id == 114
        && doc.data["MonoBehaviour"]["m_Script"]["guid"]
            .as_str()
            .and_then(|guid| index.resolve(guid))
            .and_then(Path::file_stem)
            .is_some_and(|stem| stem == name)
}

fn missing_prefab(evidence: String) -> SettingsSceneError {
    SettingsSceneError::MissingDependency {
        owner: "kspsettings.unity/SettingsSpawner".into(),
        field: "prefabs[0].prefab",
        expected_type: "UICanvasPrefab",
        evidence,
    }
}

struct ScreenSpawn<'a> {
    guid: &'a str,
    path: &'a Path,
    canvas_prefab_id: i64,
}

fn screen_spawn<'a>(
    source: &'a Scene,
    index: &'a GuidIndex,
) -> Result<ScreenSpawn<'a>, SettingsSceneError> {
    let components = source
        .documents()
        .iter()
        .find(|doc| {
            doc.class_id == 1
                && doc.data["GameObject"]["m_Name"].as_str() == Some("SettingsSpawner")
        })
        .and_then(|object| source.game_object_components(object.file_id))
        .ok_or(SettingsSceneError::MissingSpawnerPrefabReference)?;
    let spawner = components
        .iter()
        .flatten()
        .find(|doc| script_is(doc, index, "UICanvasPrefabSpawner"))
        .ok_or(SettingsSceneError::MissingSpawnerPrefabReference)?;
    let prefab = &spawner.data["MonoBehaviour"]["prefabs"][0]["prefab"];
    let guid = prefab["guid"]
        .as_str()
        .ok_or(SettingsSceneError::MissingSpawnerPrefabReference)?;
    let canvas_prefab_id = prefab["fileID"]
        .as_i64()
        .filter(|id| *id != 0)
        .ok_or(SettingsSceneError::MissingSpawnerPrefabReference)?;
    let path = index.resolve(guid).ok_or_else(|| {
        missing_prefab(format!(
            "source GUID {guid} is absent from the Assets GUID index"
        ))
    })?;
    Ok(ScreenSpawn {
        guid,
        path,
        canvas_prefab_id,
    })
}

impl ScreenSpawn<'_> {
    fn controller<'a>(
        &self,
        prefab: &'a Scene,
        index: &GuidIndex,
    ) -> Result<&'a Document, SettingsSceneError> {
        // The spawner points to UICanvasPrefab, not to SettingsScreen itself.
        let canvas = prefab
            .document(self.canvas_prefab_id)
            .filter(|doc| script_is(doc, index, "UICanvasPrefab"))
            .and_then(|doc| prefab.resolve_local(&doc.data["MonoBehaviour"]["canvas"]))
            .filter(|doc| doc.class_id == 223)
            .ok_or_else(|| {
                missing_prefab(format!(
                    "{} document {} does not reference a local Canvas",
                    self.path.display(),
                    self.canvas_prefab_id
                ))
            })?;
        prefab
            .resolve_local(&canvas.data["Canvas"]["m_GameObject"])
            .and_then(|owner| prefab.game_object_components(owner.file_id))
            .and_then(|components| {
                components
                    .into_iter()
                    .flatten()
                    .find(|doc| script_is(doc, index, "SettingsScreen"))
            })
            .ok_or_else(|| SettingsSceneError::MissingDependency {
                owner: self.path.display().to_string(),
                field: "component",
                expected_type: "KSP.UI.Screens.Settings.SettingsScreen",
                evidence: format!(
                    "no SettingsScreen script resolved on Canvas {}",
                    canvas.file_id
                ),
            })
    }
}

fn setup_error(evidence: String) -> SettingsSceneError {
    SettingsSceneError::MissingDependency {
        owner: "SettingsScreen".into(),
        field: "setupPrefab",
        expected_type: "SettingsScreenSetup prefab reference",
        evidence,
    }
}

fn validate_setup(reference: &Yaml, index: &GuidIndex) -> Result<(), SettingsSceneError> {
    let path = reference["guid"]
        .as_str()
        .and_then(|guid| index.resolve(guid))
        .ok_or_else(|| setup_error("unresolved setup asset GUID".into()))?;
    let setup = parse_scene(&read_asset(path)?)?;
    let id = reference["fileID"].as_i64().unwrap_or_default();
    if id == 0
        || !setup
            .document(id)
            .is_some_and(|doc| script_is(doc, index, "SettingsScreenSetup"))
    {
        return Err(setup_error(format!(
            "{} document {id} is not SettingsScreenSetup",
            path.display()
        )));
    }
    Ok(())
}

/// Expand before `SceneAssets::try_collect`. Missing setup data leaves only the
/// serialized hierarchy. Optional KSP_SETTINGS_DATA is a read-only YAML/JSON
/// mapping with the source controller's `fileID` and external `setupPrefab` PPtr.
pub fn expand_settings_scene(
    source: &Scene,
    index: &GuidIndex,
) -> Result<Scene, SettingsSceneError> {
    expand_with_recovery(source, index, || {
        std::env::var_os("KSP_SETTINGS_DATA")
            .map(|path| read_asset(Path::new(&path)))
            .transpose()
    })
}

fn recover_setup(
    controller: &Document,
    index: &GuidIndex,
    recovery: impl FnOnce() -> Result<Option<String>, SettingsSceneError>,
) -> Result<Option<Yaml>, SettingsSceneError> {
    let setup = &controller.data["MonoBehaviour"]["setupPrefab"];
    if !setup.is_badvalue() && !setup.is_null() && setup["fileID"].as_i64() != Some(0) {
        validate_setup(setup, index)?;
        return Ok(None);
    }
    let Some(text) = recovery()? else {
        eprintln!(
            "SettingsScreen document {} has no setupPrefab reference; using the serialized hierarchy only (KSP_SETTINGS_DATA unset)",
            controller.file_id
        );
        return Ok(None);
    };
    let data = YamlLoader::load_from_str(&text)
        .map_err(|error| SettingsSceneError::Parse(format!("KSP_SETTINGS_DATA: {error}")))?;
    let [entry] = data.as_slice() else {
        return Err(setup_error(
            "expected one KSP_SETTINGS_DATA document".into(),
        ));
    };
    if entry["fileID"].as_i64() != Some(controller.file_id) {
        return Err(setup_error(format!(
            "KSP_SETTINGS_DATA does not match controller {}",
            controller.file_id
        )));
    }
    validate_setup(&entry["setupPrefab"], index)?;
    Ok(Some(entry["setupPrefab"].clone()))
}

pub(crate) fn expand_with_recovery(
    source: &Scene,
    index: &GuidIndex,
    recovery: impl FnOnce() -> Result<Option<String>, SettingsSceneError>,
) -> Result<Scene, SettingsSceneError> {
    let spawn = screen_spawn(source, index)?;
    let text = read_asset(spawn.path)?;
    let prefab = parse_scene(&text)?;
    let controller = spawn.controller(&prefab, index)?;
    let recovered = recover_setup(controller, index, recovery)?;

    // The shared standalone fallback parents to the spawner transform because
    // kspsettings does not serialize UIMasterController.mainCanvas.
    let scene = prefab::with_canvas_spawners(source, index).map_err(SettingsSceneError::Parse)?;
    if !scene.documents().iter().any(|doc| {
        doc.class_id == 1001
            && source.document(doc.file_id).is_none()
            && doc.data["PrefabInstance"]["m_SourcePrefab"]["guid"].as_str() == Some(spawn.guid)
    }) {
        return Err(missing_prefab("SettingsSpawner did not spawn an active canvas".into()));
    }
    let mut screen = Some(text);
    let expanded = prefab::expand(&scene, |guid| {
        if guid.eq_ignore_ascii_case(spawn.guid)
            && let Some(text) = screen.take()
        {
            return Ok(text);
        }
        let path = index
            .resolve(guid)
            .ok_or_else(|| format!("unresolved source GUID {guid}"))?;
        read_asset(path).map_err(|error| error.to_string())
    })
    .map_err(SettingsSceneError::Parse)?;
    let Some(reference) = recovered else {
        return Ok(expanded);
    };
    let mut docs = expanded.documents().to_vec();
    let mut controllers = docs.iter_mut().filter(|doc| {
        source.document(doc.file_id).is_none() && script_is(doc, index, "SettingsScreen")
    });
    let Some(controller) = controllers.next().filter(|_| controllers.next().is_none()) else {
        return Err(setup_error(
            "expected one expanded SettingsScreen controller".into(),
        ));
    };
    controller
        .data
        .as_mut_hash()
        .and_then(|map| map.get_mut(&Yaml::String("MonoBehaviour".into())))
        .and_then(Yaml::as_mut_hash)
        .ok_or_else(|| setup_error("invalid SettingsScreen mapping".into()))?
        .insert(Yaml::String("setupPrefab".into()), reference);
    Scene::from_documents(docs).map_err(SettingsSceneError::Parse)
}
