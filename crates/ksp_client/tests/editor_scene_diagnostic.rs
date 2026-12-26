#[allow(dead_code)]
#[path = "../src/canvas.rs"]
mod canvas;
#[path = "../src/editor_scene.rs"]
mod editor_scene;
#[allow(dead_code)]
#[path = "../src/prepare.rs"]
mod prepare;

use ksp_assets::{guid::GuidIndex, unity::Scene};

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

    let text = std::fs::read_to_string(&scene_path).unwrap();
    let scene =
        Scene::from_documents(ksp_assets::unity::parse_as(&text, "editor.unity").unwrap()).unwrap();
    let index = GuidIndex::scan(&asset_root).unwrap();
    let assets = editor_scene::collect_editor_assets(&scene, &index)
        .unwrap_or_else(|error| panic!("cannot collect {}: {error}", scene_path.display()));
    let canvas = canvas::Canvas::collect(&assets, &index);
    let draws = prepare::prepare(&assets.meshes);
    let inspection = editor_scene::inspect_editor_assets(assets);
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
    assert_eq!(
        active_cameras,
        [
            "sceneryCam",
            "Main Camera",
            "Camera",
            "markerCam",
            "CargoCamera"
        ]
    );
    assert_eq!(inspection.ui.canvases, 2);
    assert!(inspection.ui.rect_transforms > 0);
    assert!(inspection.ui.buttons > 0);
    assert!(inspection.ui.text_components > 0);
    let root = inspection
        .source
        .ui
        .components
        .iter()
        .find(|component| component.raw["Canvas"]["m_RenderMode"].as_i64() == Some(1))
        .expect("expanded editor screen-space Canvas");
    let camera_id = root.raw["Canvas"]["m_Camera"]["fileID"].as_i64().unwrap();
    let camera = inspection
        .source
        .cameras
        .iter()
        .find(|camera| camera.component_id == camera_id)
        .expect("remapped Canvas camera");
    assert!(camera.enabled && camera.active_in_hierarchy && camera.orthographic);
    assert_eq!(camera.culling_mask, 1 << 5);
    assert!(draws.is_empty());
    assert!(!canvas.elements.is_empty());
    assert!(canvas.elements.iter().all(|element| matches!(
        &element.graphic, canvas::Graphic::Button { label, .. } if label.is_empty()
    )));
    let result =
        editor_scene::check_editor_renderability(&inspection.source.cameras, &draws, &canvas);
    eprintln!("EDITOR DIAGNOSTIC: renderability={result:?}");
    assert!(result.unwrap_err().contains("drawable Canvas graphic"));

    let mut cameras = inspection.source.cameras.clone();
    cameras[0].enabled = false;
    for camera in &mut cameras[1..] {
        camera.active_in_hierarchy = false;
    }
    assert!(
        editor_scene::check_editor_renderability(&cameras, &draws, &canvas)
            .unwrap_err()
            .contains("no enabled camera")
    );
}
