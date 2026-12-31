//! Collect the original editor scene and its serialized canvas spawners.
//! This does not implement vessel construction or runtime interaction.

use std::path::Path;

use crate::{
    canvas::{Canvas, Graphic},
    prepare::PreparedDraw,
};
use ksp_assets::{
    SceneAssets, guid::GuidIndex, scene_graph::Camera, ui::ComponentKind, unity::Scene,
};

#[path = "editor_scene/vab_model.rs"]
mod vab_model;

/// Takes the original, unexpanded editor scene and the client's existing index.
pub fn collect_editor_assets(scene: &Scene, index: &GuidIndex) -> Result<SceneAssets, String> {
    let scene = ksp_assets::prefab::with_canvas_spawners(scene, index)?;
    SceneAssets::try_collect(&scene, index, |_, _| Ok(()))
}

/// Check the renderer's prepared inputs, not the raw MonoBehaviour inventory.
/// An empty button still supplies a hit region, but it does not draw anything.
pub fn check_editor_renderability(
    cameras: &[Camera],
    draws: &[PreparedDraw],
    canvas: &Canvas,
) -> Result<(), String> {
    let mut active = cameras
        .iter()
        .filter(|c| c.enabled && c.active_in_hierarchy)
        .peekable();
    if active.peek().is_none() {
        return Err("editor.unity: no enabled camera in the active hierarchy".into());
    }
    let layers = active.fold(0, |mask, camera| mask | camera.culling_mask);
    let has_mesh = draws
        .iter()
        .any(|draw| !draw.indices.is_empty() && layers & (1_u32 << draw.layer) != 0);
    let has_graphic = canvas.elements.iter().any(|element| {
        element.color[3] > 0.0
            && match &element.graphic {
                Graphic::Image(id) => canvas.textures.get(*id).is_some(),
                Graphic::Text(text, _, font) => {
                    !text.trim().is_empty() && canvas.fonts.get(*font).is_some()
                }
                Graphic::Button { label, .. } => {
                    !label.trim().is_empty() && !canvas.fonts.is_empty()
                }
                Graphic::LoadingScreen => false,
            }
    });
    if !has_mesh && !has_graphic {
        return Err(format!(
            "editor.unity: no mesh draw on an active camera layer or drawable Canvas graphic ({} prepared draws, {} Canvas elements)",
            draws.len(),
            canvas.elements.len()
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneRole {
    pub name: String,
    pub game_object_id: i64,
    pub active_in_hierarchy: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CameraInspection {
    pub name: String,
    pub camera: Camera,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiInspection {
    pub components: usize,
    pub canvases: usize,
    pub rect_transforms: usize,
    pub buttons: usize,
    pub text_components: usize,
}

pub struct EditorSceneInspection {
    pub source: SceneAssets,
    pub roles: Vec<SceneRole>,
    pub cameras: Vec<CameraInspection>,
    pub ui: UiInspection,
}

impl EditorSceneInspection {
    pub fn role(&self, name: &str) -> Option<&SceneRole> {
        self.roles.iter().find(|role| role.name == name)
    }

    pub fn active_camera_names(&self) -> impl Iterator<Item = &str> {
        self.cameras
            .iter()
            .filter(|entry| entry.camera.enabled && entry.camera.active_in_hierarchy)
            .map(|entry| entry.name.as_str())
    }

    /// Active cameras in Unity's render order (lower depth renders first).
    pub fn active_cameras_in_render_order(&self) -> Vec<&CameraInspection> {
        let mut cameras: Vec<_> = self
            .cameras
            .iter()
            .filter(|entry| entry.camera.enabled && entry.camera.active_in_hierarchy)
            .collect();
        cameras.sort_by(|a, b| a.camera.depth.total_cmp(&b.camera.depth));
        cameras
    }
}

/// Names observed on meaningful editor-scene GameObjects. Matching is exact so
/// similarly named decoration is not silently promoted to a scene role.
const ROLE_NAMES: [&str; 5] = [
    "SceneLogic",
    "Main Camera",
    "markerCam",
    "sceneryCam",
    "CargoCamera",
];

/// Load an original Unity editor scene and its asset tree through the shared
/// prefab, graph, camera, mesh, and UI loaders. Paths remain caller-selected.
#[allow(dead_code)]
pub fn load_editor_scene(
    scene_path: impl AsRef<Path>,
    asset_root: impl AsRef<Path>,
) -> Result<EditorSceneInspection, String> {
    let scene_path = scene_path.as_ref();
    let asset_root = asset_root.as_ref();
    let text = std::fs::read_to_string(scene_path)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let scene = Scene::from_documents(
        ksp_assets::unity::parse_as(&text, "editor.unity").map_err(|error| error.to_string())?,
    )?;
    let index = GuidIndex::scan(asset_root)
        .map_err(|error| format!("{}: {error}", asset_root.display()))?;
    collect_editor_assets(&scene, &index).map(inspect_editor_assets)
}

pub fn inspect_editor_assets(source: SceneAssets) -> EditorSceneInspection {
    let roles = source
        .graph
        .nodes
        .iter()
        .filter(|node| ROLE_NAMES.contains(&node.name.as_str()))
        .map(|node| SceneRole {
            name: node.name.clone(),
            game_object_id: node.game_object_id,
            active_in_hierarchy: node.active_in_hierarchy,
        })
        .collect();
    let cameras = source
        .cameras
        .iter()
        .filter_map(|camera| {
            let name = source
                .graph
                .nodes
                .iter()
                .find(|node| node.transform_id == camera.transform_id)?
                .name
                .clone();
            Some(CameraInspection {
                name,
                camera: camera.clone(),
            })
        })
        .collect();
    let count = |kind| {
        source
            .ui
            .components
            .iter()
            .filter(|component| component.kind == kind)
            .count()
    };
    let ui = UiInspection {
        components: source.ui.components.len(),
        canvases: count(ComponentKind::Canvas),
        rect_transforms: count(ComponentKind::RectTransform),
        buttons: count(ComponentKind::Button),
        text_components: count(ComponentKind::Text),
    };

    EditorSceneInspection {
        source,
        roles,
        cameras,
        ui,
    }
}

/// Optional integration test paths; absence of local KSP data is not a failure.
pub fn load_configured_editor_scene() -> Result<Option<EditorSceneInspection>, String> {
    let (Some(scene), Some(asset_root)) = (
        std::env::var_os("KSP_EDITOR_SCENE"),
        std::env::var_os("KSP_EDITOR_ASSET_ROOT"),
    ) else {
        return Ok(None);
    };
    load_editor_scene(scene, asset_root).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_editor_scene_roles_graph_cameras_and_ui_when_configured() {
        let Some(inspection) = load_configured_editor_scene().unwrap() else {
            return;
        };
        for role_name in ROLE_NAMES {
            assert!(
                inspection.role(role_name).is_some(),
                "expected editor scene role {role_name}"
            );
        }
        assert!(!inspection.source.graph.nodes.is_empty());
        assert!(!inspection.cameras.is_empty());
        for camera_name in ["markerCam", "sceneryCam", "Main Camera", "CargoCamera"] {
            assert!(
                inspection
                    .cameras
                    .iter()
                    .any(|camera| camera.name == camera_name),
                "expected camera {camera_name} in loaded editor scene"
            );
        }
        assert!(inspection.ui.components > 17);
        assert_eq!(inspection.ui.canvases, 2);
        assert!(inspection.ui.rect_transforms > 0);
        assert!(inspection.ui.buttons > 0);
        assert!(inspection.ui.text_components > 0);
        assert_eq!(inspection.active_camera_names().count(), 5);
        let render_order = inspection
            .active_cameras_in_render_order()
            .into_iter()
            .map(|camera| (camera.name.as_str(), camera.camera.depth))
            .collect::<Vec<_>>();
        assert!(
            render_order.windows(2).all(|pair| pair[0].1 <= pair[1].1),
            "active cameras must be ordered by ascending serialized depth: {render_order:?}"
        );
        let scenery_index = render_order
            .iter()
            .position(|(name, _)| *name == "sceneryCam")
            .expect("original editor scene scenery camera");
        let main_index = render_order
            .iter()
            .position(|(name, _)| *name == "Main Camera")
            .expect("original editor scene main camera");
        assert!(scenery_index < main_index);
    }

    #[test]
    fn no_camera_is_not_a_renderable_editor() {
        assert!(check_editor_renderability(&[], &[], &Canvas::default()).is_err());
    }

    #[test]
    fn scene_roles_are_exact_and_ordered_by_source_graph() {
        let names = ["Main Camera", "unrelated", "SceneLogic", "markerCam"];
        let roles: Vec<_> = names
            .iter()
            .filter(|name| ROLE_NAMES.contains(name))
            .copied()
            .collect();
        assert_eq!(roles, ["Main Camera", "SceneLogic", "markerCam"]);
    }
}
