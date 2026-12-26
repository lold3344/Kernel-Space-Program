use std::collections::HashMap;

use super::{scene_component_owner, serialized_object_reference};
use ksp_assets::unity::{Scene, parse};
use rustydotnet::values::Value;
use yaml_rust2::Yaml;

fn yaml(input: &str) -> Yaml {
    yaml_rust2::YamlLoader::load_from_str(input)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
}

#[test]
fn unity_pptr_shape_resolves_internal_document_reference() {
    let documents = HashMap::from([(42, 9001), (i64::MIN, 9002)]);
    for (id, handle) in [(42, 9001), (i64::MIN, 9002)] {
        let pointer = yaml(&format!("{{fileID: {id}}}"));
        assert_eq!(
            serialized_object_reference(&pointer, &documents),
            Ok(Value::Ref(handle))
        );
    }
}

#[test]
fn external_pptr_never_aliases_a_local_document_with_the_same_file_id() {
    let documents = HashMap::from([(42, 9001)]);
    for guid in ["abcdef0123456789abcdef0123456789", "null", "0"] {
        let pointer = yaml(&format!("{{fileID: 42, guid: {guid}, type: 3}}"));
        let note = serialized_object_reference(&pointer, &documents).unwrap_err();
        assert!(
            note.contains("external") && note.contains("fileID 42"),
            "{note}"
        );
    }
}

#[test]
fn null_and_missing_local_references_stay_null() {
    let documents = HashMap::from([(0, 9001)]);
    for pointer in ["{fileID: 0}", "{fileID: 0, guid: abc}", "{fileID: 42}"] {
        assert_eq!(
            serialized_object_reference(&yaml(pointer), &documents),
            Ok(Value::Null),
            "pointer: {pointer}"
        );
    }
}

#[test]
fn invalid_managed_ids_do_not_wrap_into_live_references() {
    for invalid in [0, -1, i64::from(u32::MAX) + 2] {
        let docs = HashMap::from([(42, invalid)]);
        assert!(serialized_object_reference(&yaml("{fileID: 42}"), &docs).is_err());
    }
}

#[test]
fn external_owner_does_not_attach_a_component_to_a_local_game_object() {
    let input = "--- !u!1 &42\nGameObject: {}\n--- !u!114 &43\nMonoBehaviour:\n  m_GameObject: {fileID: 42, guid: abcdef0123456789abcdef0123456789, type: 3}\n";
    let scene = Scene::from_documents(parse(input).unwrap()).unwrap();
    assert_eq!(
        scene_component_owner(&scene, scene.document(43).unwrap()),
        None
    );
}

#[test]
fn nested_struct_is_not_misclassified_as_object_reference() {
    for input in ["{x: 1, y: 2, z: 3}", "{fileID: 42, x: 1}"] {
        let note = serialized_object_reference(&yaml(input), &HashMap::new()).unwrap_err();
        assert!(note.contains("nested struct"), "{note}");
    }
}
