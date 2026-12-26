#[path = "../src/settings_scene.rs"]
mod settings_scene;

use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    unity::{self, Scene},
};
use settings_scene::{SettingsSceneError, expand_settings_scene, expand_with_recovery};

fn scene(text: &str) -> Scene {
    Scene::from_documents(unity::parse(text).unwrap()).unwrap()
}

#[test]
fn an_unrelated_prefabs_array_does_not_supply_the_settings_reference() {
    let source = scene(
        "--- !u!114 &4\nMonoBehaviour:\n  prefabs:\n  - prefab: {fileID: 2, guid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}\n",
    );
    assert!(matches!(
        expand_settings_scene(&source, &GuidIndex::default()),
        Err(SettingsSceneError::MissingSpawnerPrefabReference)
    ));
}

#[test]
fn settings_expansion_preserves_the_original_hierarchy_and_validates_recovered_setup() {
    let Some(install_root) = ksp_assets::install_root() else {
        eprintln!("SKIP: KSP install/export is unavailable");
        return;
    };
    let root = install_root.join("Assets");
    let index = GuidIndex::scan(&root).unwrap();
    let text = std::fs::read_to_string(root.join("_Scenes/kspsettings.unity")).unwrap();
    let source = scene(&text);
    let expanded = expand_settings_scene(&source, &index).unwrap();
    let assets = SceneAssets::try_collect(&expanded, &index, |_, _| Ok(())).unwrap();
    for original in source.documents() {
        assert_eq!(
            assets.documents.document(original.file_id).unwrap().data,
            original.data
        );
    }
    let node = |name: &str| {
        assets
            .graph
            .nodes
            .iter()
            .find(|node| node.name == name)
            .unwrap()
    };
    assert_eq!(
        node("SettingsScreen").parent,
        Some(node("SettingsSpawner").transform_id)
    );

    let controller_guid = "b03b557edb9c9c7ead4504a0e0d997eb";
    assert!(
        index
            .resolve(controller_guid)
            .unwrap()
            .ends_with("SettingsScreen.cs")
    );
    let controllers: Vec<_> = assets
        .documents
        .documents()
        .iter()
        .filter(|doc| {
            doc.data["MonoBehaviour"]["m_Script"]["guid"].as_str() == Some(controller_guid)
        })
        .collect();
    assert_eq!(controllers.len(), 1);
    let controller = controllers[0];
    assert!(controller.data["MonoBehaviour"]["canvasName"].is_badvalue());
    assert_ne!(controller.file_id, 114854814034669886);

    // Audited external PPtr, supplied in memory only. Never patch the export.
    let sidecar = "fileID: 114854814034669886\nsetupPrefab: {fileID: 114313868891189573, guid: 17f9be95742bc174e827c4f147204ccf, type: 2}\n";
    let recovered = expand_with_recovery(&source, &index, || Ok(Some(sidecar.into()))).unwrap();
    let setup =
        &recovered.document(controller.file_id).unwrap().data["MonoBehaviour"]["setupPrefab"];
    assert_eq!(setup["fileID"].as_i64(), Some(114313868891189573));
    assert_eq!(
        setup["guid"].as_str(),
        Some("17f9be95742bc174e827c4f147204ccf")
    );
    assert!(recovered.resolve_local(setup).is_none());
    assert_eq!(expanded.documents().len(), recovered.documents().len());
    let original_prefab =
        scene(&std::fs::read_to_string(root.join("GameObject/SettingsScreen.prefab")).unwrap());
    let original =
        &original_prefab.document(114854814034669886).unwrap().data["MonoBehaviour"]["setupPrefab"];
    if original.is_badvalue() {
        let without_recovery = expand_with_recovery(&source, &index, || Ok(None)).unwrap();
        assert!(without_recovery.document(controller.file_id).unwrap().data["MonoBehaviour"]["setupPrefab"].is_badvalue());
        for invalid in [
            sidecar.replace("114854814034669886", "0"),
            sidecar.replace("114313868891189573", "1"),
        ] {
            assert!(matches!(
                expand_with_recovery(&source, &index, || Ok(Some(invalid))),
                Err(SettingsSceneError::MissingDependency {
                    field: "setupPrefab",
                    ..
                })
            ));
        }
    }
}
