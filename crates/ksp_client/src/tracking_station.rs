//! Runtime-facing adapter for the original Tracking Station and prefab assets.
//!
//! Provides original render/UI data and an explicit host-owned exit action.
//! It does not execute Unity callbacks, populate saved vessels, simulate orbits,
//! or integrate the production client's scene routing.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use ksp_assets::{SceneAssets, guid::GuidIndex, prefab, unity};
use yaml_rust2::Yaml;

/// Collect the original scene and its serialized canvas spawns in one renderer
/// graph. The shared expander remaps prefab-local IDs before UI and camera lookup.
pub fn collect_tracking_station_assets(
    scene: &unity::Scene,
    index: &GuidIndex,
) -> Result<SceneAssets, String> {
    let source = prefab::with_canvas_spawners(scene, index)?;
    SceneAssets::try_collect(&source, index, |_, _| Ok(()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedReference {
    pub source: PathBuf,
    pub document_id: i64,
    pub yaml_path: String,
    pub file_id: i64,
    pub guid: String,
}

pub struct LoadedTrackingPrefab {
    pub source: PathBuf,
    pub guid: String,
    pub assets: SceneAssets,
}

/// Fully expanded scene data and the original prefab assets requested by its
/// serialized prefab spawners. Prefabs retain independent graphs so their
/// original local file IDs remain meaningful.
pub struct LoadedTrackingStation {
    pub source: PathBuf,
    pub assets: SceneAssets,
    pub prefabs: Vec<LoadedTrackingPrefab>,
    pub unresolved_references: Vec<UnresolvedReference>,
}

/// Scene route requested by the tracking station runtime. The application owns
/// the active scene and applies this request at its next scene boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackingStationRoute {
    TrackingStation,
    SpaceCenter,
}

/// A host action backed by a control in the loaded original prefab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackingStationControl {
    pub source: PathBuf,
    pub name: String,
    pub game_object_id: i64,
    pub component_id: i64,
    pub action: TrackingStationAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackingStationAction {
    ReturnToSpaceCenter,
}

/// Runtime adapter for the original Tracking Station scene and its serialized
/// prefab. The host can prepare/draw its assets, inspect controls, and apply
/// the route returned by `activate_control` at its scene boundary.
pub struct TrackingStationRuntime {
    loaded: LoadedTrackingStation,
    controls: Vec<TrackingStationControl>,
    route: TrackingStationRoute,
    elapsed: f64,
}

impl TrackingStationRuntime {
    pub fn load(
        scene_path: impl AsRef<Path>,
        asset_root: impl AsRef<Path>,
    ) -> Result<Self, String> {
        let loaded = load_tracking_station(scene_path, asset_root)?;
        let controls = station_controls(&loaded);
        Ok(Self {
            loaded,
            controls,
            route: TrackingStationRoute::TrackingStation,
            elapsed: 0.0,
        })
    }

    pub fn assets(&self) -> &SceneAssets {
        &self.loaded.assets
    }

    pub fn prefabs(&self) -> &[LoadedTrackingPrefab] {
        &self.loaded.prefabs
    }

    pub fn controls(&self) -> &[TrackingStationControl] {
        &self.controls
    }

    pub fn control(&self, name: &str) -> Option<&TrackingStationControl> {
        self.controls.iter().find(|control| control.name == name)
    }

    /// Scene and referenced prefab assets the renderer should prepare and draw.
    pub fn render_assets(&self) -> impl Iterator<Item = &SceneAssets> {
        std::iter::once(&self.loaded.assets).chain(self.loaded.prefabs.iter().map(|p| &p.assets))
    }

    /// Enabled cameras from the scene and loaded prefab, in scene/prefab order.
    pub fn active_cameras(&self) -> impl Iterator<Item = &ksp_assets::scene_graph::Camera> {
        self.render_assets().flat_map(|assets| {
            assets
                .cameras
                .iter()
                .filter(|camera| camera.enabled && camera.active_in_hierarchy)
        })
    }

    /// UI component snapshots from the original scene and prefab, preserving
    /// their serialized data for existing UI preparation code.
    pub fn ui_components(&self) -> impl Iterator<Item = &ksp_assets::ui::Component> {
        self.render_assets()
            .flat_map(|assets| assets.ui.components.iter())
    }

    pub fn loaded(&self) -> &LoadedTrackingStation {
        &self.loaded
    }

    /// Advance the bounded adapter clock; station simulation is not implemented.
    pub fn update(&mut self, delta_time: f64) -> Result<TrackingStationRoute, String> {
        validate_delta_time(delta_time)?;
        self.elapsed += delta_time.min(0.1);
        Ok(self.route)
    }

    /// Activate a source-backed host control and return its requested route.
    pub fn activate_control(
        &mut self,
        source: impl AsRef<Path>,
        component_id: i64,
    ) -> Result<TrackingStationRoute, String> {
        let source = source.as_ref();
        let control = self
            .controls
            .iter()
            .find(|control| control.source == source && control.component_id == component_id)
            .ok_or_else(|| {
                format!(
                    "no tracking station control for component {component_id} in {}",
                    source.display()
                )
            })?;
        match control.action {
            TrackingStationAction::ReturnToSpaceCenter => {
                self.request_return_to_space_center();
            }
        }
        Ok(self.route)
    }

    pub fn elapsed(&self) -> f64 {
        self.elapsed
    }

    pub fn request_return_to_space_center(&mut self) -> TrackingStationRoute {
        self.route = TrackingStationRoute::SpaceCenter;
        self.route
    }

    pub fn route(&self) -> TrackingStationRoute {
        self.route
    }
}

fn station_controls(loaded: &LoadedTrackingStation) -> Vec<TrackingStationControl> {
    loaded
        .prefabs
        .iter()
        .flat_map(|prefab| {
            prefab
                .assets
                .graph
                .nodes
                .iter()
                .filter(|node| node.name == "Button Exit" && node.active_in_hierarchy)
                .filter_map(move |node| {
                    let button = prefab.assets.ui.components.iter().find(|component| {
                        component.kind == ksp_assets::ui::ComponentKind::Button
                            && component.enabled == Some(true)
                            && component
                                .game_object
                                .as_ref()
                                .is_some_and(|owner| owner.file_id == node.game_object_id)
                    })?;
                    Some(TrackingStationControl {
                        source: prefab.source.clone(),
                        name: node.name.clone(),
                        game_object_id: node.game_object_id,
                        component_id: button.file_id,
                        action: TrackingStationAction::ReturnToSpaceCenter,
                    })
                })
        })
        .collect()
}

fn validate_delta_time(delta_time: f64) -> Result<(), String> {
    if !delta_time.is_finite() || delta_time < 0.0 {
        return Err(format!("invalid tracking station delta time {delta_time}"));
    }
    Ok(())
}

/// Load a tracking station `.unity` scene and all prefab assets referenced by
/// serialized fields named `prefab`. Scene and prefab data stay at their
/// original paths; `asset_root` selects the user's original KSP Assets tree.
pub fn load_tracking_station(
    scene_path: impl AsRef<Path>,
    asset_root: impl AsRef<Path>,
) -> Result<LoadedTrackingStation, String> {
    let scene_path = scene_path.as_ref();
    let asset_root = asset_root.as_ref();
    let index = GuidIndex::scan(asset_root)
        .map_err(|error| format!("{}: {error}", asset_root.display()))?;
    let source = load_scene(scene_path)?;
    let assets = SceneAssets::try_collect(&source, &index, |_, _| Ok(()))?;

    let mut unresolved_references = Vec::new();
    let mut pending = VecDeque::new();
    collect_references(
        &assets.documents,
        scene_path,
        &index,
        &mut pending,
        &mut unresolved_references,
    );

    let mut visited = HashSet::new();
    let mut prefabs = Vec::new();
    while let Some((path, guid)) = pending.pop_front() {
        if !visited.insert(path.clone()) {
            continue;
        }
        let source_scene = load_scene(&path)?;
        let prefab_assets = SceneAssets::try_collect(&source_scene, &index, |_, _| Ok(()))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        collect_references(
            &prefab_assets.documents,
            &path,
            &index,
            &mut pending,
            &mut unresolved_references,
        );
        prefabs.push(LoadedTrackingPrefab {
            source: path,
            guid,
            assets: prefab_assets,
        });
    }

    Ok(LoadedTrackingStation {
        source: scene_path.to_path_buf(),
        assets,
        prefabs,
        unresolved_references,
    })
}

fn load_scene(path: &Path) -> Result<unity::Scene, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    unity::parse(&text)
        .and_then(unity::Scene::from_documents)
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn collect_references(
    scene: &unity::Scene,
    source: &Path,
    index: &GuidIndex,
    pending: &mut VecDeque<(PathBuf, String)>,
    unresolved: &mut Vec<UnresolvedReference>,
) {
    for document in scene.documents() {
        let root = match document.class_id {
            114 => "MonoBehaviour",
            _ => continue,
        };
        visit_yaml(
            &document.data[root],
            root,
            document.file_id,
            source,
            index,
            pending,
            unresolved,
        );
    }
}

fn visit_yaml(
    value: &Yaml,
    yaml_path: &str,
    document_id: i64,
    source: &Path,
    index: &GuidIndex,
    pending: &mut VecDeque<(PathBuf, String)>,
    unresolved: &mut Vec<UnresolvedReference>,
) {
    if let Some(map) = value.as_hash() {
        let file_id = value["fileID"].as_i64();
        let guid = value["guid"].as_str();
        if let (Some(file_id), Some(guid)) = (file_id, guid)
            && file_id != 0
        {
            if let Some(path) = index.resolve(guid) {
                if (yaml_path.ends_with(".prefab") || yaml_path == "prefab")
                    && path
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("prefab"))
                {
                    pending.push_back((path.to_path_buf(), guid.to_owned()));
                }
            } else {
                unresolved.push(UnresolvedReference {
                    source: source.to_path_buf(),
                    document_id,
                    yaml_path: yaml_path.to_owned(),
                    file_id,
                    guid: guid.to_owned(),
                });
            }
        }
        for (key, child) in map {
            if let Some(key) = key.as_str() {
                let child_path = if yaml_path.is_empty() {
                    key.to_owned()
                } else {
                    format!("{yaml_path}.{key}")
                };
                visit_yaml(
                    child,
                    &child_path,
                    document_id,
                    source,
                    index,
                    pending,
                    unresolved,
                );
            }
        }
    } else if let Some(items) = value.as_vec() {
        for (item_index, child) in items.iter().enumerate() {
            visit_yaml(
                child,
                &format!("{yaml_path}[{item_index}]"),
                document_id,
                source,
                index,
                pending,
                unresolved,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_original_tracking_station_scene_and_serialized_prefabs() {
        let Some(root) = ksp_assets::install_root() else {
            eprintln!("Original KSP assets unavailable; test skipped");
            return;
        };
        let root = root.join("Assets");
        let mut runtime =
            TrackingStationRuntime::load(root.join("_Scenes/trackingStation.unity"), root)
                .expect("load original tracking station scene and prefabs");
        let prefab_count = runtime.prefabs().len();
        let loaded = runtime.loaded();

        assert!(
            loaded
                .assets
                .graph
                .nodes
                .iter()
                .any(|node| node.name == "KnowledgeBase")
        );
        let spawn = loaded
            .assets
            .ui
            .components
            .iter()
            .flat_map(|component| &component.references)
            .find(|reference| reference.path == "prefabs[0].prefab")
            .expect("serialized station prefab reference");
        assert!(!loaded.unresolved_references.iter().any(|reference| {
            reference.source == loaded.source
                && reference.file_id == spawn.file_id
                && Some(&reference.guid) == spawn.guid.as_ref()
        }));
        let tracking_station = loaded
            .prefabs
            .iter()
            .find(|prefab| {
                prefab
                    .source
                    .file_name()
                    .is_some_and(|name| name == "TrackingStation.prefab")
            })
            .expect("TrackingStation prefab result");
        assert_eq!(spawn.guid.as_ref(), Some(&tracking_station.guid));
        let tracking_station = &tracking_station.assets;
        let wrapper = tracking_station.documents.document(spawn.file_id).unwrap();
        let canvas = tracking_station
            .documents
            .resolve_local(&wrapper.data["MonoBehaviour"]["canvas"])
            .expect("serialized canvas wrapper must point to a local Canvas");
        assert_eq!(canvas.class_id, 223);
        assert!(
            tracking_station
                .graph
                .nodes
                .iter()
                .any(|node| { node.name == "RootCanvas" && node.active_in_hierarchy })
        );
        assert!(
            tracking_station
                .graph
                .nodes
                .iter()
                .any(|node| { node.name == "VesselList" && node.active_in_hierarchy })
        );
        assert!(
            !tracking_station.cameras.is_empty(),
            "tracking station camera missing"
        );
        assert!(
            tracking_station
                .ui
                .components
                .iter()
                .any(|component| component.kind == ksp_assets::ui::ComponentKind::Canvas),
            "tracking station Canvas component missing"
        );
        assert_eq!(runtime.route(), TrackingStationRoute::TrackingStation);
        assert_eq!(
            runtime.update(0.016).unwrap(),
            TrackingStationRoute::TrackingStation
        );
        assert!(runtime.elapsed() > 0.0);
        assert_eq!(runtime.render_assets().count(), 1 + prefab_count);
        let exit = runtime
            .control("Button Exit")
            .expect("original exit control");
        assert_eq!(exit.action, TrackingStationAction::ReturnToSpaceCenter);
        let (exit_source, exit_component) = (exit.source.clone(), exit.component_id);
        assert_eq!(
            runtime
                .activate_control(&exit_source, exit_component)
                .unwrap(),
            TrackingStationRoute::SpaceCenter
        );
        assert_eq!(runtime.route(), TrackingStationRoute::SpaceCenter);
    }

    #[test]
    fn tracking_station_runtime_rejects_invalid_delta_time() {
        assert!(validate_delta_time(f64::NAN).is_err());
        assert!(validate_delta_time(f64::INFINITY).is_err());
        assert!(validate_delta_time(-0.01).is_err());
        assert!(validate_delta_time(0.0).is_ok());
    }
}
