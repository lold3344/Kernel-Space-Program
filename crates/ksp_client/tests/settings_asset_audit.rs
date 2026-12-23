#[path = "../src/settings_scene.rs"]
mod settings_scene;

#[test]
fn settings_loader_returns_original_scene_and_expanded_prefab_with_typed_blocker() {
    let Some(install_root) = ksp_assets::install_root() else {
        return;
    };
    let loaded = settings_scene::load_settings_source(install_root.join("Assets"))
        .expect("original Settings scene and referenced prefab must load");

    assert!(loaded.source_scene.documents().iter().any(|doc| {
        doc.class_id == 1 && doc.data["GameObject"]["m_Name"].as_str() == Some("SettingsSpawner")
    }));
    assert!(
        loaded
            .screen_prefab_path
            .ends_with("GameObject/SettingsScreen.prefab")
    );
    assert!(loaded.screen_prefab.documents().iter().any(|doc| {
        doc.class_id == 114
            && doc.data["MonoBehaviour"]["m_Script"]["guid"].as_str()
                == Some("e03d50269f151b21ef359127143be171")
    }));
    let blocker = loaded
        .blocker
        .expect("the actual source should expose the missing setupPrefab reference");
    assert_eq!(blocker.field, "setupPrefab");
    assert_eq!(
        blocker.expected_type,
        "SettingsScreenSetup prefab reference"
    );
    assert!(blocker.evidence.contains("no setupPrefab reference"));
    assert!(blocker.evidence.contains("may exist as a separate asset"));
    assert!(blocker.evidence.contains("does not link it"));
}
