use std::collections::{HashMap, HashSet};

use ksp_assets::{install_root, unity};

#[test]
fn original_loading_scene_rect_transform_children_match_father_links() {
    let Some(root) = install_root() else {
        eprintln!("Original KSP installation unavailable; serialized UI invariant test skipped");
        return;
    };
    let path = root.join("Assets/_Scenes/ksploading.unity");
    if !path.is_file() {
        eprintln!(
            "Original loading scene unavailable at {}; test skipped",
            path.display()
        );
        return;
    }

    let text = std::fs::read_to_string(&path).expect("read original loading scene");
    let scene = unity::parse(&text)
        .and_then(unity::Scene::from_documents)
        .expect("parse original loading scene");
    let transforms: HashMap<_, _> = scene
        .documents()
        .iter()
        .filter(|document| matches!(document.class_id, 4 | 224))
        .map(|document| {
            let key = if document.class_id == 224 {
                "RectTransform"
            } else {
                "Transform"
            };
            (document.file_id, &document.data[key])
        })
        .collect();

    let mut children_by_parent: HashMap<i64, HashSet<i64>> = HashMap::new();
    for (&child_id, transform) in &transforms {
        let parent_id = transform["m_Father"]["fileID"]
            .as_i64()
            .unwrap_or_else(|| panic!("transform {child_id} has no serialized m_Father fileID"));
        if parent_id == 0 {
            continue;
        }
        assert!(
            transforms.contains_key(&parent_id),
            "transform {child_id} has dangling serialized parent {parent_id}"
        );
        assert!(
            children_by_parent
                .entry(parent_id)
                .or_default()
                .insert(child_id),
            "transform {child_id} is listed under its parent more than once"
        );
    }

    let mut checked_parent_links = 0;
    for (&parent_id, parent) in &transforms {
        let serialized_children = parent["m_Children"]
            .as_vec()
            .unwrap_or_else(|| panic!("transform {parent_id} has no serialized m_Children list"));
        let mut child_ids = HashSet::new();
        for child in serialized_children {
            let child_id = child["fileID"]
                .as_i64()
                .unwrap_or_else(|| panic!("transform {parent_id} has malformed m_Children entry"));
            assert!(
                child_ids.insert(child_id),
                "transform {parent_id} serializes child {child_id} more than once"
            );
            let child_transform = transforms.get(&child_id).unwrap_or_else(|| {
                panic!("transform {parent_id} serializes dangling child {child_id}")
            });
            assert_eq!(
                child_transform["m_Father"]["fileID"].as_i64(),
                Some(parent_id),
                "child {child_id} does not point back to serialized parent {parent_id}"
            );
        }
        assert_eq!(
            child_ids,
            children_by_parent.remove(&parent_id).unwrap_or_default(),
            "transform {parent_id}: m_Children and child m_Father links disagree"
        );
        checked_parent_links += child_ids.len();
    }
    assert!(
        checked_parent_links > 0,
        "loading scene has no serialized transform links"
    );
    assert!(
        children_by_parent.is_empty(),
        "some parent links were not checked"
    );
}
