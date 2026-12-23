use std::path::Path;

use ksp_assets::{SceneAssets, guid::GuidIndex};
use ksp_launcher::scene_cache::{CacheStatus, SceneCache};

#[test]
fn original_tracking_station_expands_the_serialized_knowledge_base_canvas() {
    let root = Path::new("C:/MGames/In Development/Kerbal Space Program/Assets");
    if !root.is_dir() {
        eprintln!(
            "Original KSP assets unavailable at {}; test skipped",
            root.display()
        );
        return;
    }

    let index = GuidIndex::scan(root).expect("index original assets");
    let path = root.join("_Scenes/trackingStation.unity");
    let cache_dir = tempfile::tempdir().expect("create scene cache directory");
    let source = SceneCache::new(cache_dir.path())
        .load_file(&path)
        .expect("load original tracking station scene")
        .scene;
    let spawner = &source
        .document(8)
        .expect("TrackingStationSpawner component")
        .data["MonoBehaviour"];
    let prefab_ref = &spawner["prefabs"][0]["prefab"];
    let prefab_guid = prefab_ref["guid"].as_str().expect("serialized prefab GUID");
    let prefab_path = index
        .resolve(prefab_guid)
        .expect("resolve serialized prefab");
    assert_eq!(
        prefab_path.file_name().and_then(|name| name.to_str()),
        Some("TrackingStation.prefab")
    );
    let prefab = SceneCache::new(cache_dir.path())
        .load_file(prefab_path)
        .expect("load original TrackingStation prefab")
        .scene;
    let assets = SceneAssets::collect(&prefab, &index, |_, _| {})
        .expect("collect original tracking station prefab");

    assert!(
        assets
            .graph
            .nodes
            .iter()
            .any(|node| { node.name == "RootCanvas" && node.active_in_hierarchy })
    );
    assert!(
        assets
            .graph
            .nodes
            .iter()
            .any(|node| { node.name == "VesselList" && node.active_in_hierarchy })
    );
    assert!(
        assets
            .ui
            .components
            .iter()
            .any(|component| component.kind == ksp_assets::ui::ComponentKind::Canvas)
    );
    assert!(
        !assets.cameras.is_empty(),
        "tracking station UI camera missing"
    );
    assert!(
        assets.meshes.failures.is_empty(),
        "{:?}",
        assets.meshes.failures
    );
}

#[test]
fn original_scenes_expand_from_cached_documents() {
    let root = Path::new("C:/MGames/In Development/Kerbal Space Program/Assets");
    if !root.is_dir() {
        eprintln!(
            "Original KSP assets unavailable at {}; test skipped",
            root.display()
        );
        return;
    }
    let index = GuidIndex::scan(root).expect("index original assets");
    let temp = tempfile::tempdir().expect("create cache directory");
    let cache = SceneCache::new(temp.path());
    for name in [
        "ksploading.unity",
        "kspMainMenu.unity",
        "pFlight4.unity",
        "editor.unity",
        "spaceCenter.unity",
    ] {
        let path = root.join("_Scenes").join(name);
        let cold = cache
            .load_file(&path)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            matches!(cold.status, CacheStatus::Miss),
            "{name}: {:?}",
            cold.status
        );
        let warm = cache
            .load_file(&path)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            matches!(warm.status, CacheStatus::Hit),
            "{name}: {:?}",
            warm.status
        );
        let assets = SceneAssets::collect(&warm.scene, &index, |_, _| {})
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(!assets.graph.nodes.is_empty(), "{name}: no scene objects");
        assert!(
            assets.meshes.failures.is_empty(),
            "{name}: {:?}",
            assets.meshes.failures
        );
        assert!(
            !assets.ui.components.is_empty(),
            "{name}: no serialized UI inventory"
        );
        if name != "spaceCenter.unity" {
            assert!(!assets.cameras.is_empty(), "{name}: no cameras");
        }
        if name == "kspMainMenu.unity" {
            assert!(!assets.meshes.instances.is_empty(), "{name}: no renderers");
        }
        if name == "ksploading.unity" {
            assert!(
                assets
                    .ui
                    .components
                    .iter()
                    .any(|c| c.kind == ksp_assets::ui::ComponentKind::Canvas)
            );
        }
        if name == "editor.unity" {
            let camera_nodes = assets
                .graph
                .nodes
                .iter()
                .filter(|node| !node.cameras.is_empty())
                .map(|node| node.name.as_str())
                .collect::<std::collections::HashSet<_>>();
            for role in ["Main Camera", "markerCam", "sceneryCam", "CargoCamera"] {
                assert!(camera_nodes.contains(role), "editor.unity: missing {role}");
            }
            assert_eq!(
                assets.cameras.len(),
                4,
                "editor.unity: unexpected camera rig"
            );
            assert!(
                assets.cameras.iter().all(|camera| camera.far > camera.near),
                "editor.unity: invalid camera clipping range"
            );
        }
    }
}
