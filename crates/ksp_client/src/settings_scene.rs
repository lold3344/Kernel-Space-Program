//! Resolve the standalone Settings scene's serialized canvas spawner.

use std::{
    collections::HashMap,
    error::Error,
    fmt::{self, Write},
    path::{Path, PathBuf},
};

use ksp_assets::{
    guid::GuidIndex,
    prefab,
    ui::{ComponentKind, UiComponents},
    unity::{self, Document, Scene},
};
use yaml_rust2::{Yaml, YamlEmitter, YamlLoader};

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

pub(crate) fn settings_data_path() -> PathBuf {
    std::env::var_os("KSP_SETTINGS_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join("opencode/ksp_settings_recovery/settings.json")
        })
}

fn migrate_overlay_guid(path: &Path, expected_guid: &str) -> Result<(), SettingsSceneError> {
    let content = read_asset(path)?;
    let mut data = YamlLoader::load_from_str(&content)
        .map_err(|error| SettingsSceneError::Parse(format!("{}: {error}", path.display())))?;
    if data.len() != 1 || data[0]["schemaVersion"].as_i64() != Some(1) {
        return Ok(());
    }
    if data[0]["screenGuid"]
        .as_str()
        .is_none_or(|guid| !guid.eq_ignore_ascii_case(expected_guid))
    {
        let root = data[0].as_mut_hash().ok_or_else(|| {
            SettingsSceneError::Parse(format!(
                "{}: overlay root must be a mapping",
                path.display()
            ))
        })?;
        root.insert(
            Yaml::String("screenGuid".into()),
            Yaml::String(expected_guid.into()),
        );
        write_overlay(path, &data[0])?;
    }
    Ok(())
}

fn write_overlay(path: &Path, data: &Yaml) -> Result<(), SettingsSceneError> {
    let mut serialized = String::new();
    YamlEmitter::new(&mut serialized)
        .dump(data)
        .map_err(|error| SettingsSceneError::Parse(format!("{}: {error}", path.display())))?;
    atomic_replace(path, serialized.as_bytes()).map_err(|source| SettingsSceneError::Io {
        path: path.to_owned(),
        source,
    })
}

fn atomic_replace(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing_file: *const u16, new_file: *const u16, flags: u32) -> i32;
    }

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(source, destination)
}

fn read_overlay(path: &Path, guid: &str) -> Result<Yaml, SettingsSceneError> {
    migrate_overlay_guid(path, guid)?;
    let mut data = YamlLoader::load_from_str(&read_asset(path)?)
        .map_err(|error| SettingsSceneError::Parse(format!("{}: {error}", path.display())))?;
    if data.len() != 1
        || data[0]["schemaVersion"].as_i64() != Some(1)
        || !data[0]["screenGuid"]
            .as_str()
            .is_some_and(|id| id.eq_ignore_ascii_case(guid))
    {
        return Err(SettingsSceneError::Parse(format!(
            "{}: expected schemaVersion 1 and screenGuid {guid}",
            path.display()
        )));
    }
    Ok(data.remove(0))
}

fn sprite_names(report: &Yaml) -> Result<HashMap<&str, &str>, SettingsSceneError> {
    let mut names = HashMap::new();
    let sprites = report["sprites"]
        .as_vec()
        .ok_or_else(|| SettingsSceneError::Parse("missing recovery.json sprites".into()))?;
    for sprite in sprites {
        for usage in sprite["uses"].as_vec().into_iter().flatten() {
            if usage["field"].as_str() != Some("m_Sprite") {
                continue;
            }
            let id = usage["component"]
                .as_str()
                .ok_or_else(|| SettingsSceneError::Parse("missing sprite component".into()))?;
            let name = sprite["png"]
                .as_str()
                .filter(|name| name.ends_with(".png") && !name.contains(['/', '\\', ':', '\0']))
                .ok_or_else(|| {
                    SettingsSceneError::Parse(format!("invalid sprite PNG basename for {id}"))
                })?;
            if names.insert(id, name).is_some() {
                return Err(SettingsSceneError::Parse(format!(
                    "duplicate sprite for {id}"
                )));
            }
        }
    }
    Ok(names)
}

// Recovery values reflect the installed language. Use the original Settings keys instead.
fn english_label(token: &str) -> &str {
    match token {
        "#autoLOC_900734" => "Settings",
        "#autoLOC_149513" | "#autoLOC_190328" => "OK",
        "#autoLOC_900739" => "Apply",
        "#autoLOC_900735" => "Revert",
        "#autoLOC_190768" | "#autoLOC_900535" => "Cancel",
        "#autoLOC_900738" => "Reset",
        "#autoLOC_900736" => "Reset Display Mode",
        "#autoLOC_900737" => "Switch to windowed mode and return to the main menu?",
        _ => token,
    }
}

fn apply_overlay(prefab: &Scene, data: &Yaml, report: &Yaml) -> Result<String, SettingsSceneError> {
    let components = data["components"]
        .as_hash()
        .ok_or_else(|| SettingsSceneError::Parse("missing Settings components".into()))?;
    let sprites = sprite_names(report)?;
    let ui = UiComponents::from_scene(prefab);
    let mut docs = prefab.documents().to_vec();
    for (key, fields) in components {
        let id = key
            .as_str()
            .ok_or_else(|| SettingsSceneError::Parse("invalid component key".into()))?;
        let file_id = id
            .parse::<i64>()
            .map_err(|_| SettingsSceneError::Parse(format!("invalid component ID {id}")))?;
        let mono = docs
            .iter_mut()
            .find(|doc| doc.file_id == file_id && doc.class_id == 114)
            .and_then(|doc| doc.data.as_mut_hash())
            .and_then(|map| map.get_mut(&Yaml::String("MonoBehaviour".into())))
            .and_then(Yaml::as_mut_hash)
            .ok_or_else(|| SettingsSceneError::Parse(format!("missing MonoBehaviour {id}")))?;
        for (field, value) in fields
            .as_hash()
            .ok_or_else(|| SettingsSceneError::Parse(format!("invalid fields for {id}")))?
        {
            let name = field
                .as_str()
                .ok_or_else(|| SettingsSceneError::Parse(format!("invalid field for {id}")))?;
            if matches!(
                name,
                "fileID"
                    | "guid"
                    | "m_ObjectHideFlags"
                    | "m_CorrespondingSourceObject"
                    | "m_PrefabInstance"
                    | "m_PrefabAsset"
                    | "m_GameObject"
                    | "m_Enabled"
                    | "m_EditorHideFlags"
                    | "m_Script"
                    | "m_Name"
                    | "m_EditorClassIdentifier"
                    | "recoveredSprite"
                    | "recoveredBorder"
                    | "recoveredPixelsPerUnit"
            ) {
                return Err(SettingsSceneError::Parse(format!(
                    "protected Settings field {id}.{name}"
                )));
            }
            let value = if name == "m_text" {
                let label = &report["labels"][id];
                let Some(token) = value.as_str().filter(|_| label["token"] == *value) else {
                    return Err(SettingsSceneError::Parse(format!(
                        "missing or mismatched label for {id}"
                    )));
                };
                Yaml::String(english_label(token).into())
            } else {
                value.clone()
            };
            mono.insert(field.clone(), value);
        }
        if let Some(name) = sprites.get(id)
            && ui
                .components
                .iter()
                .any(|c| c.file_id == file_id && c.kind == ComponentKind::Image)
        {
            mono.insert(
                Yaml::String("recoveredSprite".into()),
                Yaml::String((*name).into()),
            );
            if let Some(sprite) = report["sprites"]
                .as_vec()
                .into_iter()
                .flatten()
                .find(|sprite| sprite["png"].as_str() == Some(*name))
            {
                mono.insert(
                    Yaml::String("recoveredBorder".into()),
                    sprite["border"].clone(),
                );
                mono.insert(
                    Yaml::String("recoveredPixelsPerUnit".into()),
                    sprite["pixelsPerUnit"].clone(),
                );
            }
        }
    }
    // The shared expander takes serialized prefab text. Retain Unity headers so
    // it remaps all recovered local PPtrs together with the original hierarchy.
    let mut output = String::new();
    for doc in docs {
        let mut body = String::new();
        YamlEmitter::new(&mut body)
            .dump(&doc.data)
            .map_err(|error| SettingsSceneError::Parse(error.to_string()))?;
        let suffix = if doc.stripped { " stripped" } else { "" };
        writeln!(
            output,
            "--- !u!{} &{}{suffix}\n{}",
            doc.class_id,
            doc.file_id,
            body.strip_prefix("---\n").unwrap_or(&body)
        )
        .unwrap();
    }
    Ok(output)
}

/// Resolve after expansion so the ID matches the Button in the live canvas.
pub fn cancel_button(scene: &Scene, index: &GuidIndex) -> Option<i64> {
    screen_button(scene, index, "buttonCancel")
}

fn screen_button(scene: &Scene, index: &GuidIndex, field: &str) -> Option<i64> {
    let controller = scene.documents().iter().find(|doc| {
        script_is(doc, index, "SettingsScreen")
            && doc.data["MonoBehaviour"]["m_Enabled"].as_i64() != Some(0)
    })?;
    let button = scene.resolve_local(&controller.data["MonoBehaviour"][field])?;
    let raw = &button.data["MonoBehaviour"];
    (button.class_id == 114
        && raw["m_Enabled"].as_i64() != Some(0)
        && raw["m_Interactable"].as_i64() != Some(0)
        && raw["m_Interactable"].as_bool() != Some(false))
    .then_some(button.file_id)
}

/// Resolve after expansion so the ID matches the Button in the live canvas.
#[allow(dead_code)]
pub fn apply_button(scene: &Scene, index: &GuidIndex) -> Option<i64> {
    screen_button(scene, index, "buttonApply")
}

/// Resolve after expansion so the ID matches the Button in the live canvas.
#[allow(dead_code)]
pub fn accept_button(scene: &Scene, index: &GuidIndex) -> Option<i64> {
    screen_button(scene, index, "buttonAccept")
}

pub struct ResetDialog {
    pub open: i64,
    pub confirm: i64,
    pub dismiss: i64,
    pub elements: std::collections::HashSet<i64>,
}

// Collect the inactive popup once so texture and font handles survive modal transitions.
pub fn prepare_dialog(
    scene: &Scene,
    index: &GuidIndex,
    graph: &mut ksp_assets::scene_graph::SceneGraph,
) -> Option<ResetDialog> {
    let controller = scene.documents().iter().find(|doc| {
        script_is(doc, index, "SettingsScreen")
            && doc.data["MonoBehaviour"]["m_Enabled"].as_i64() != Some(0)
    })?;
    let popup = scene.resolve_local(&controller.data["MonoBehaviour"]["popUpReset"])?;
    let root = graph
        .nodes
        .iter()
        .find(|n| n.game_object_id == popup.file_id)?;
    let mut transforms = std::collections::HashSet::from([root.transform_id]);
    loop {
        let count = transforms.len();
        for n in &graph.nodes {
            if n.parent.is_some_and(|p| transforms.contains(&p)) {
                transforms.insert(n.transform_id);
            }
        }
        if count == transforms.len() {
            break;
        }
    }
    let owners: std::collections::HashSet<_> = graph
        .nodes
        .iter()
        .filter(|n| transforms.contains(&n.transform_id))
        .map(|n| n.game_object_id)
        .collect();
    let mut elements = std::collections::HashSet::new();
    let mut actions = [None; 2];
    for doc in scene.documents() {
        let raw = &doc.data["MonoBehaviour"];
        if !raw["m_GameObject"]["fileID"]
            .as_i64()
            .is_some_and(|id| owners.contains(&id))
        {
            continue;
        }
        elements.insert(doc.file_id);
        for call in raw["m_OnClick"]["m_PersistentCalls"]["m_Calls"]
            .as_vec()
            .into_iter()
            .flatten()
        {
            if call["m_MethodName"].as_str() == Some("CloseResetPopUp")
                && call["m_Mode"].as_i64() == Some(6)
                && call["m_CallState"].as_i64().is_some_and(|s| s > 0)
                && scene.resolve_local(&call["m_Target"])?.file_id == controller.file_id
            {
                let arg = call["m_Arguments"]["m_BoolArgument"].as_i64()?;
                if actions
                    .get_mut(usize::try_from(arg).ok()?)?
                    .replace(doc.file_id)
                    .is_some()
                {
                    return None;
                }
            }
        }
    }
    let dialog = ResetDialog {
        open: screen_button(scene, index, "buttonReset")?,
        confirm: actions[1]?,
        dismiss: actions[0]?,
        elements,
    };
    if dialog.confirm == dialog.dismiss {
        return None;
    }
    graph.set_active(popup.file_id, true).ok()?;
    Some(dialog)
}

pub fn revert_button(scene: &Scene, index: &GuidIndex) -> Option<i64> {
    screen_button(scene, index, "buttonRevert")
}

pub fn fullscreen_at(path: &Path) -> Result<bool, String> {
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(false);
    }
    let doc = preference_document(path)?;
    match &doc["clientFullscreen"] {
        Yaml::BadValue => Ok(false),
        Yaml::Boolean(value) => Ok(*value),
        _ => Err("Invalid clientFullscreen value".into()),
    }
}

fn preference_document(path: &Path) -> Result<Yaml, String> {
    let content = read_asset(path).map_err(|e| e.to_string())?;
    let mut docs =
        YamlLoader::load_from_str(&content).map_err(|e| format!("{}: {e}", path.display()))?;
    if docs.len() != 1
        || docs[0]["schemaVersion"].as_i64() != Some(1)
        || docs[0]["screenGuid"].as_str().is_none()
        || docs[0]["components"].as_hash().is_none()
    {
        return Err(format!("{}: invalid Settings overlay", path.display()));
    }
    Ok(docs.remove(0))
}

pub fn save_fullscreen(path: &Path, fullscreen: bool) -> Result<(), String> {
    let mut doc = preference_document(path)?;
    if doc["clientFullscreen"].as_bool() == Some(fullscreen) {
        return Ok(());
    }
    let root = doc.as_mut_hash().ok_or("invalid Settings root")?;
    root.insert(
        Yaml::String("clientFullscreen".into()),
        Yaml::Boolean(fullscreen),
    );
    write_overlay(path, &doc).map_err(|e| e.to_string())
}

/// Expand the serialized Settings canvas before `SceneAssets::try_collect`.
/// Only the in-memory prefab is overlaid, before Unity local IDs are remapped.
pub fn expand_settings_scene(
    source: &Scene,
    index: &GuidIndex,
) -> Result<Scene, SettingsSceneError> {
    let spawn = screen_spawn(source, index)?;
    let mut text = read_asset(spawn.path)?;
    let prefab = parse_scene(&text)?;
    let controller = spawn.controller(&prefab, index)?;
    let path = settings_data_path();
    if path.is_file() || std::env::var_os("KSP_SETTINGS_DATA").is_some() {
        let data = read_overlay(&path, spawn.guid)?;
        let report = read_overlay(&path.with_file_name("recovery.json"), spawn.guid)?;
        text = apply_overlay(&prefab, &data, &report)?;
        let merged = parse_scene(&text)?;
        let controller = spawn.controller(&merged, index)?;
        validate_setup(&controller.data["MonoBehaviour"]["setupPrefab"], index)?;
    } else {
        let setup = &controller.data["MonoBehaviour"]["setupPrefab"];
        if setup.is_badvalue() || setup.is_null() || setup["fileID"].as_i64() == Some(0) {
            eprintln!(
                "SettingsScreen document {} has no setupPrefab; using serialized hierarchy only (missing {})",
                controller.file_id,
                path.display()
            );
        } else {
            validate_setup(setup, index)?;
        }
    }

    // The shared standalone fallback parents to the spawner transform because
    // kspsettings does not serialize UIMasterController.mainCanvas.
    let scene = prefab::with_canvas_spawners(source, index).map_err(SettingsSceneError::Parse)?;
    if !scene.documents().iter().any(|doc| {
        doc.class_id == 1001
            && source.document(doc.file_id).is_none()
            && doc.data["PrefabInstance"]["m_SourcePrefab"]["guid"].as_str() == Some(spawn.guid)
    }) {
        return Err(missing_prefab(
            "SettingsSpawner did not spawn an active canvas".into(),
        ));
    }
    prefab::expand(&scene, |guid| {
        if guid.eq_ignore_ascii_case(spawn.guid) {
            return Ok(text.clone());
        }
        let path = index
            .resolve(guid)
            .ok_or_else(|| format!("unresolved source GUID {guid}"))?;
        read_asset(path).map_err(|error| error.to_string())
    })
    .map_err(SettingsSceneError::Parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(text: &str) -> Yaml {
        YamlLoader::load_from_str(text).unwrap().remove(0)
    }

    #[test]
    fn recovery_cannot_change_ownership_or_override_script_identity() {
        let source =
            parse_scene("--- !u!114 &42\nMonoBehaviour:\n  m_GameObject: {fileID: 1}\n").unwrap();
        let report = yaml("sprites: []");
        for key in [
            "fileID",
            "m_GameObject",
            "m_Script",
            "m_PrefabInstance",
            "recoveredSprite",
        ] {
            let overlay = yaml(&format!("components:\n  '42':\n    {key}: 7"));
            let error = apply_overlay(&source, &overlay, &report).unwrap_err();
            assert!(error.to_string().contains("protected Settings field"));
        }
    }

    #[test]
    fn localization_requires_the_original_token() {
        let source = parse_scene("--- !u!114 &42\nMonoBehaviour: {}\n").unwrap();
        let data = yaml("components: {'42': {m_text: first}}");
        let report = yaml("sprites: []\nlabels: {'42': {token: other, value: wrong}}");
        assert!(
            apply_overlay(&source, &data, &report)
                .unwrap_err()
                .to_string()
                .contains("mismatched label")
        );
    }

    #[test]
    fn only_direct_sprite_uses_with_png_basenames_are_allowed() {
        let report = yaml(
            "sprites: [{png: normal.png, uses: [{component: '1', field: m_Sprite}, {component: '2', field: m_SpriteState.m_PressedSprite}]}]",
        );
        assert_eq!(
            sprite_names(&report).unwrap(),
            HashMap::from([("1", "normal.png")])
        );
        for name in [
            "../image.png",
            r"..\image.png",
            "image.png.exe",
            "C:image.png",
        ] {
            let report = yaml(&format!(
                "sprites: [{{png: '{name}', uses: [{{component: '1', field: m_Sprite}}]}}]"
            ));
            assert!(sprite_names(&report).is_err());
        }
    }

    #[test]
    fn preference_round_trip_preserves_json_fields_and_rejects_invalid_input() {
        let path = std::env::temp_dir().join(format!("settings-save-{}.json", std::process::id()));
        let source = r#"{"schemaVersion":1,"screenGuid":"current","components":{"123":{"screenGuid":"nested","preference":"custom"}}}"#;
        std::fs::write(&path, source).unwrap();
        assert!(!fullscreen_at(&path).unwrap());
        save_fullscreen(&path, true).unwrap();
        assert!(fullscreen_at(&path).unwrap());
        let saved = yaml(&read_asset(&path).unwrap());
        assert_eq!(saved["screenGuid"].as_str(), Some("current"));
        assert_eq!(saved["components"], yaml(source)["components"]);
        save_fullscreen(&path, false).unwrap();
        assert!(!fullscreen_at(&path).unwrap());
        for invalid in ["{", "schemaVersion: 2\nscreenGuid: current\ncomponents: {}"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(save_fullscreen(&path, true).is_err());
            assert_eq!(read_asset(&path).unwrap(), invalid);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn schema_one_overlay_migrates_legacy_screen_guid_before_validation() {
        for (extension, source) in [
            (
                "json",
                "{\n  \"schemaVersion\": 1,\n  \"screenGuid\": \"d4ecdd778dd663746a5d4a3a2a31c89f\",\n  \"components\": {},\n  \"preference\": \"keep\"\n}\n",
            ),
            (
                "yaml",
                "schemaVersion: 1\nscreenGuid: d4ecdd778dd663746a5d4a3a2a31c89f\ncomponents: {}\npreference: keep\n",
            ),
        ] {
            let root = std::env::temp_dir().join(format!(
                "ksp-settings-guid-migration-{}-{}-{extension}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let path = root.join(format!("settings.{extension}"));
            std::fs::write(&path, source).unwrap();

            let overlay = read_overlay(&path, "f0472126a25c0984fad047189efa0bdf").unwrap();
            assert_eq!(
                overlay["screenGuid"].as_str(),
                Some("f0472126a25c0984fad047189efa0bdf")
            );
            assert_eq!(overlay["components"].as_hash().unwrap().len(), 0);
            assert_eq!(overlay["preference"].as_str(), Some("keep"));
            let _ = std::fs::remove_dir_all(root);
        }
    }
}
