#[path = "../src/editor_scene.rs"]
mod editor_scene;

use std::path::PathBuf;

#[test]
fn editor_scene_adapter_reports_original_scene_and_active_camera_contract() {
    let configured = match (
        std::env::var_os("KSP_EDITOR_SCENE"),
        std::env::var_os("KSP_EDITOR_ASSET_ROOT"),
    ) {
        (Some(scene), Some(asset_root)) => Some((PathBuf::from(scene), PathBuf::from(asset_root))),
        (None, None) => ksp_assets::install_root().map(|root| {
            (
                root.join("Assets/_Scenes/editor.unity"),
                root.join("Assets"),
            )
        }),
        (scene, asset_root) => panic!(
            "KSP_EDITOR_SCENE and KSP_EDITOR_ASSET_ROOT must be set together; scene={}, asset_root={}",
            scene.is_some(),
            asset_root.is_some()
        ),
    };
    let Some((scene_path, asset_root)) = configured else {
        eprintln!(
            "SKIP: original KSP editor scene unavailable; set KSP_EDITOR_SCENE and KSP_EDITOR_ASSET_ROOT"
        );
        return;
    };

    let inspection = editor_scene::load_editor_scene(&scene_path, &asset_root)
        .unwrap_or_else(|error| panic!("cannot inspect {}: {error}", scene_path.display()));
    let active_cameras = inspection.active_camera_names().collect::<Vec<_>>();

    eprintln!(
        "EDITOR DIAGNOSTIC: {} scene nodes, {} cameras ({} active), {} UI components ({} canvases, {} rect transforms, {} buttons, {} text components)",
        inspection.source.graph.nodes.len(),
        inspection.cameras.len(),
        active_cameras.len(),
        inspection.ui.components,
        inspection.ui.canvases,
        inspection.ui.rect_transforms,
        inspection.ui.buttons,
        inspection.ui.text_components,
    );
    assert!(
        !inspection.source.graph.nodes.is_empty(),
        "editor scene graph is empty"
    );
    assert!(
        !inspection.cameras.is_empty(),
        "editor scene has no cameras"
    );
    assert!(
        !active_cameras.is_empty(),
        "editor scene has no enabled camera on an active GameObject"
    );
}
