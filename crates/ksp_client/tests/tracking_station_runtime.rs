#[path = "../src/tracking_station.rs"]
mod tracking_station;

use ksp_assets::{guid::GuidIndex, ui::ComponentKind, unity};
use tracking_station::{
    TrackingStationRoute, TrackingStationRuntime, collect_tracking_station_assets,
};

#[test]
#[ignore = "external input: original KSP installation (KSP_DIR) required"]
fn original_station_combines_scene_and_spawned_ui_with_local_camera_links() {
    let root = ksp_assets::install_root()
        .expect("KSP_DIR must point to an original KSP installation for this test");
    let assets_root = root.join("Assets");
    let text = std::fs::read_to_string(assets_root.join("_Scenes/trackingStation.unity")).unwrap();
    let scene = unity::Scene::from_documents(unity::parse(&text).unwrap()).unwrap();
    assert!(
        collect_tracking_station_assets(&scene, &GuidIndex::default()).is_err(),
        "an unindexed spawner must not fall back to a bare scene or guessed prefab"
    );
    let index = GuidIndex::scan(&assets_root).unwrap();
    let assets = collect_tracking_station_assets(&scene, &index).unwrap();

    let active_node = |name: &str| {
        let mut nodes = assets.graph.nodes.iter().filter(|node| node.name == name);
        let node = nodes.next().unwrap_or_else(|| panic!("missing {name}"));
        assert!(nodes.next().is_none(), "duplicate {name}");
        assert!(node.active_in_hierarchy, "inactive {name}");
        node
    };
    for name in ["TrackingStationSpawner", "KnowledgeBase"] {
        let original = scene.document(active_node(name).game_object_id).unwrap();
        assert_eq!(original.data["GameObject"]["m_Name"].as_str(), Some(name));
    }
    assert!(active_node("VesselList").rect_transform.is_some());
    let enabled_component = |name, kind| {
        let owner = active_node(name).game_object_id;
        assets
            .ui
            .components
            .iter()
            .find(|component| {
                component.kind == kind
                    && component.enabled == Some(true)
                    && component
                        .game_object
                        .as_ref()
                        .is_some_and(|object| object.guid.is_none() && object.file_id == owner)
            })
            .unwrap_or_else(|| panic!("missing enabled component on {name}"))
    };
    let canvas = enabled_component("RootCanvas", ComponentKind::Canvas);
    let camera = assets
        .documents
        .resolve_local(&canvas.raw["Canvas"]["m_Camera"])
        .expect("RootCanvas must reference its expanded camera");
    assert!(assets.cameras.iter().any(|entry| {
        entry.component_id == camera.file_id && entry.enabled && entry.active_in_hierarchy
    }));
    enabled_component("Button Exit", ComponentKind::Button);
    assert!(
        assets.meshes.failures.is_empty(),
        "{:?}",
        assets.meshes.failures
    );
}

#[test]
#[ignore = "external input: original KSP installation (KSP_DIR) required"]
fn original_tracking_station_runtime_exposes_render_assets_and_return_route() {
    let root = ksp_assets::install_root()
        .expect("KSP_DIR must point to an original KSP installation for this test");
    let root = root.join("Assets");
    let scene_path = root.join("_Scenes/trackingStation.unity");
    let mut runtime = TrackingStationRuntime::load(&scene_path, root)
        .expect("load original tracking station runtime");
    assert_eq!(runtime.route(), TrackingStationRoute::TrackingStation);
    assert_eq!(
        runtime.update(0.016).unwrap(),
        TrackingStationRoute::TrackingStation
    );
    assert!(
        runtime
            .assets()
            .graph
            .nodes
            .iter()
            .any(|node| node.name == "KnowledgeBase")
    );
    assert!(runtime.active_cameras().next().is_some());
    let [exit] = runtime.controls() else {
        panic!("expected one host-backed exit control");
    };
    assert_eq!(exit.name, "Button Exit");
    assert!(runtime.ui_components().any(|component| {
        component.kind == ComponentKind::Button && component.file_id == exit.component_id
    }));
    assert_eq!(
        runtime.request_return_to_space_center(),
        TrackingStationRoute::SpaceCenter
    );
}
