#[path = "../src/credits.rs"]
mod credits;

use std::path::{Path, PathBuf};

#[test]
fn original_credits_scene_produces_serialized_text_draws_when_available() {
    let Some(install_root) = ksp_assets::install_root() else {
        eprintln!("SKIP: KSP install/export is unavailable");
        return;
    };
    let assets_root = install_root.join("Assets");
    let source = assets_root.join("_Scenes/kspcredits.unity");
    if !source.is_file() {
        eprintln!("SKIP: original credits scene is unavailable");
        return;
    }
    let loaded = credits::load_original(&assets_root)
        .unwrap_or_else(|error| panic!("cannot load original credits scene: {error}"));
    assert!(!loaded.draws.is_empty());
    assert!(loaded.draws.iter().all(|draw| {
        !draw.vertices.is_empty()
            && !draw.indices.is_empty()
            && draw.texture.width > 0
            && draw.texture.height > 0
            && draw.transparent
    }));
}

#[test]
fn missing_original_credits_scene_reports_its_path() {
    let path = PathBuf::from("missing-ksp-assets");
    let error = credits::load_original(Path::new(&path)).unwrap_err();
    assert!(error.contains("kspcredits.unity"));
    assert!(error.contains("missing-ksp-assets"));
}
