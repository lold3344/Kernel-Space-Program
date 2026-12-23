#[path = "../src/tracking_station.rs"]
mod tracking_station;

use std::path::Path;
use tracking_station::{TrackingStationRoute, TrackingStationRuntime};

#[test]
fn original_tracking_station_runtime_exposes_render_assets_and_return_route() {
    let root = Path::new("C:/MGames/In Development/Kerbal Space Program/Assets");
    if !root.is_dir() {
        eprintln!(
            "Original KSP assets unavailable at {}; test skipped",
            root.display()
        );
        return;
    }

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
    assert!(
        runtime
            .render_assets()
            .any(|assets| !assets.cameras.is_empty())
    );
    assert_eq!(
        runtime.request_return_to_space_center(),
        TrackingStationRoute::SpaceCenter
    );
}
