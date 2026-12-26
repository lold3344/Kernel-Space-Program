#[path = "../src/credits.rs"]
mod credits;

use ksp_assets::{
    legacy_text_mesh::{LegacyTextMeshes, TextAnchor},
    scene_graph::SceneGraph,
    unity::{self, Scene},
};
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
    assert!(!loaded.draws.is_empty(), "{:?}", loaded.diagnostics);
    let yaml = std::fs::read_to_string(source).unwrap();
    let scene = Scene::from_documents(unity::parse(&yaml).unwrap()).unwrap();
    let graph = SceneGraph::from_scene(&scene).unwrap();
    let meshes = LegacyTextMeshes::from_scene(&scene, &graph).unwrap();
    let active = meshes
        .components
        .iter()
        .filter(|mesh| mesh.active_in_hierarchy && !mesh.text.trim().is_empty());
    assert_eq!(loaded.draws.len(), active.clone().count());
    for (draw, mesh) in loaded.draws.iter().zip(active) {
        let id = draw.component_id;
        assert_eq!(id, mesh.component_id);
        assert_eq!(draw.game_object_id, mesh.game_object_id);
        assert_eq!(draw.world_matrix, mesh.world_matrix);
        assert_eq!(draw.color, mesh.color);
        assert!(draw.transparent && !draw.indices.is_empty());
        assert!(
            draw.texture.rgba.chunks_exact(4).any(|pixel| pixel[3] > 0),
            "TextMesh {id}: empty raster"
        );
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut bottom = f32::INFINITY;
        let mut top = f32::NEG_INFINITY;
        for vertex in &draw.vertices {
            assert!(
                vertex.uv.iter().all(|uv| (0.0..=1.0).contains(uv)),
                "TextMesh {id}: out-of-range UV {:?}",
                vertex.uv
            );
            left = left.min(vertex.pos[0]);
            right = right.max(vertex.pos[0]);
            bottom = bottom.min(vertex.pos[1]);
            top = top.max(vertex.pos[1]);
        }
        let tolerance = mesh.character_size / 10.0;
        let height_px = (top - bottom) / tolerance;
        assert!(
            (height_px - draw.texture.height as f32).abs() < 1.001,
            "TextMesh {id}: {height_px} font pixels in geometry, {} in texture",
            draw.texture.height
        );
        match mesh.anchor {
            TextAnchor::MiddleCenter => assert!(
                (left + right).abs() < tolerance,
                "TextMesh {id}: not centered"
            ),
            TextAnchor::MiddleRight => {
                assert!(right.abs() < tolerance, "TextMesh {id}: not right anchored")
            }
            _ => continue,
        }
        assert!(
            (top + bottom).abs() < tolerance,
            "TextMesh {id}: not vertically centered"
        );
    }
}

#[test]
fn missing_original_credits_scene_reports_its_path() {
    let path = PathBuf::from("missing-ksp-assets");
    let error = credits::load_original(Path::new(&path)).unwrap_err();
    assert!(error.contains("kspcredits.unity"));
    assert!(error.contains("missing-ksp-assets"));
}
