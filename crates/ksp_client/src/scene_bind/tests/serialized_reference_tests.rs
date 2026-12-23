use std::collections::HashMap;

use super::serialized_object_reference;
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
    let mut documents = HashMap::new();
    documents.insert(42, 9001);
    let pointer = yaml("{fileID: 42, guid: abcdef0123456789abcdef0123456789, type: 3}");

    assert_eq!(
        serialized_object_reference(&pointer, &documents),
        Some(Value::Ref(9001))
    );
}

#[test]
fn unity_pptr_shape_maps_null_and_external_references_to_null() {
    let documents = HashMap::new();
    for pointer in [
        "{fileID: 0}",
        "{fileID: 42, guid: abcdef0123456789abcdef0123456789, type: 3}",
    ] {
        assert_eq!(
            serialized_object_reference(&yaml(pointer), &documents),
            Some(Value::Null),
            "pointer: {pointer}"
        );
    }
}

#[test]
fn nested_struct_is_not_misclassified_as_object_reference() {
    let value = yaml("{x: 1, y: 2, z: 3}");
    assert_eq!(serialized_object_reference(&value, &HashMap::new()), None);
}
