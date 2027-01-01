#[path = "../src/settings_scene.rs"]
mod settings_scene;

use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    ui::ComponentKind,
    unity::{self, Scene},
};
use settings_scene::{SettingsSceneError, expand_settings_scene};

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
fn settings_recovery_preserves_ownership_and_remaps_local_references() {
    let Some(install_root) = ksp_assets::install_root() else {
        eprintln!("SKIP: KSP install/export is unavailable");
        return;
    };
    let root = install_root.join("Assets");
    let index = GuidIndex::scan(&root).unwrap();
    let text = std::fs::read_to_string(root.join("_Scenes/kspsettings.unity")).unwrap();
    // A real canvas wrapper for a different screen is not a Settings controller.
    let other_canvas = scene(
        &text
            .replace("114271992099900808", "114735289932070364")
            .replace(
                "d4ecdd778dd663746a5d4a3a2a31c89f",
                "bfb36af5268efba4bbd93ac0222560a0",
            ),
    );
    assert!(matches!(
        expand_settings_scene(&other_canvas, &index),
        Err(SettingsSceneError::MissingDependency {
            field: "component",
            expected_type: "KSP.UI.Screens.Settings.SettingsScreen",
            ..
        })
    ));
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
    let controllers: Vec<_> = assets
        .documents
        .documents()
        .iter()
        .filter(|doc| {
            doc.data["MonoBehaviour"]["m_Script"]["guid"].as_str() == Some(controller_guid)
        })
        .collect();
    assert_eq!(controllers.len(), 1);
    let controller = &controllers[0].data["MonoBehaviour"];
    assert!(controller["canvasName"].is_badvalue());
    let owner = expanded.resolve_local(&controller["m_GameObject"]).unwrap();
    assert_eq!(owner.data["GameObject"]["m_Name"].as_str(), Some("Canvas"));
    if std::env::var_os("KSP_SETTINGS_DATA").is_none()
        && !settings_scene::settings_data_path().is_file()
    {
        eprintln!("SKIP: no local Settings recovery overlay");
        return;
    }
    let setup = &controller["setupPrefab"];
    assert_eq!(setup["fileID"].as_i64(), Some(114313868891189573));
    assert_eq!(
        setup["guid"].as_str(),
        Some("17f9be95742bc174e827c4f147204ccf")
    );
    assert!(expanded.resolve_local(setup).is_none());
    let cancel = settings_scene::cancel_button(&expanded, &index).unwrap();
    let mut graph = assets.graph;
    let dialog = settings_scene::prepare_dialog(&expanded, &index, &mut graph).unwrap();
    assert_eq!(
        controller["buttonReset"]["fileID"].as_i64(),
        Some(dialog.open)
    );
    assert_eq!(
        controller["buttonRevert"]["fileID"].as_i64(),
        settings_scene::revert_button(&expanded, &index)
    );
    assert!(!dialog.elements.contains(&dialog.open));
    for id in [dialog.dismiss, dialog.confirm] {
        assert!(dialog.elements.contains(&id));
        assert!(
            assets
                .ui
                .components
                .iter()
                .any(|c| c.file_id == id && c.kind == ComponentKind::Button)
        );
    }
    assert!(assets.ui.components.iter().any(|component| component.file_id == cancel && component.kind == ComponentKind::Button));
    assert_eq!(controller["buttonCancel"]["fileID"].as_i64(), Some(cancel));
    for field in [
        "buttonApply",
        "buttonAccept",
        "buttonCancel",
        "buttonRevert",
        "buttonReset",
    ] {
        let button = expanded.resolve_local(&controller[field]).unwrap();
        assert!(button.file_id < 0);
        assert!(
            expanded
                .resolve_local(&button.data["MonoBehaviour"]["m_TargetGraphic"])
                .is_some()
        );
    }
    let mut labels = 0;
    let mut sprites = 0;
    for component in &assets.ui.components {
        let mono = &component.raw["MonoBehaviour"];
        if let Some(text) = mono["m_text"].as_str() {
            assert!(!text.is_empty() && !text.starts_with("#autoLOC_"));
            labels += 1;
        }
        if let Some(name) = mono["recoveredSprite"].as_str() {
            assert_eq!(component.kind, ComponentKind::Image);
            assert!(name.ends_with(".png") && !name.contains(['/', '\\', ':']));
            assert!(
                settings_scene::settings_data_path()
                    .with_file_name(name)
                    .is_file()
            );
            sprites += 1;
        }
    }
    assert_eq!((labels, sprites), (10, 10));
}
