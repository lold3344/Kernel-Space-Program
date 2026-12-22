use std::path::Path;

use ksp_assets::{SceneAssets, guid::GuidIndex};
use ksp_launcher::scene_cache::{CacheStatus, SceneCache};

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
    }
}
