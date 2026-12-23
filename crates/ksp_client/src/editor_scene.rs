//! Loader-backed inspection of the original editor scene. This is scene data
//! only; it does not implement a VAB, vessel editor, or runtime interaction.

use std::path::Path;

use ksp_assets::{SceneAssets, guid::GuidIndex, scene_graph::Camera, unity::Scene};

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
    let source = SceneAssets::try_collect(&scene, &index, |_, _| Ok(()))?;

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
    let ui = UiInspection {
        components: source.ui.components.len(),
        canvases: source
            .ui
            .components
            .iter()
            .filter(|component| component.kind == ksp_assets::ui::ComponentKind::Canvas)
            .count(),
        rect_transforms: source
            .ui
            .components
            .iter()
            .filter(|component| component.kind == ksp_assets::ui::ComponentKind::RectTransform)
            .count(),
        buttons: source
            .ui
            .components
            .iter()
            .filter(|component| component.kind == ksp_assets::ui::ComponentKind::Button)
            .count(),
        text_components: source
            .ui
            .components
            .iter()
            .filter(|component| {
                matches!(
                    component.kind,
                    ksp_assets::ui::ComponentKind::Text
                        | ksp_assets::ui::ComponentKind::MonoBehaviour
                ) && component.raw["MonoBehaviour"]["m_Script"]["guid"]
                    .as_str()
                    .is_some_and(|guid| {
                        guid.eq_ignore_ascii_case("f4688fdb7df04437aeb418b961361dc5")
                    })
            })
            .count(),
    };

    Ok(EditorSceneInspection {
        source,
        roles,
        cameras,
        ui,
    })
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
        assert_eq!(inspection.ui.components, 17);
        assert_eq!(inspection.ui.canvases, 0);
        assert_eq!(inspection.ui.rect_transforms, 0);
        assert_eq!(inspection.ui.buttons, 0);
        assert_eq!(inspection.ui.text_components, 0);
        assert!(inspection.active_camera_names().count() > 0);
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
