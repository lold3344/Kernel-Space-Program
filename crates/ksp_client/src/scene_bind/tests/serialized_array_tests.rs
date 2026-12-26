use super::*;
use rustydotnet::assembly::Assembly;
use rustydotnet::heap::Object;

// Minimal in-memory CLI metadata: a GameObject TypeRef, a base class with
// an inherited field and a derived class with the requested signature.
fn fixture(signature: &[u8]) -> (ScriptRuntime, Value) {
    let mut tables = vec![0; 24];
    tables[8] = 0b10110; // TypeRef, TypeDef, Field
    for rows in [1u32, 2, 2] {
        tables.extend(rows.to_le_bytes());
    }
    let strings = b"\0GameObject\0UnityEngine\0Base\0Derived\0inherited\0items\0";
    let idx = |name: &str| {
        strings
            .windows(name.len())
            .position(|s| s == name.as_bytes())
            .unwrap() as u16
    };
    let mut row = |words: &[u16]| tables.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    row(&[0, idx("GameObject"), idx("UnityEngine")]);
    row(&[0, 0, idx("Base"), 0, 0, 1, 1]);
    row(&[0, 0, idx("Derived"), 0, 4, 2, 1]);
    row(&[6, idx("inherited"), 1]);
    row(&[6, idx("items"), 5]);
    let mut blobs = vec![0, 3, 6, 0x1d, 8, signature.len() as u8];
    blobs.extend(signature);
    let mut metadata = vec![0; 20];
    metadata[..4].copy_from_slice(b"BSJB");
    metadata[18] = 3;
    let mut offset = 20u32 + 12 + 20 + 16;
    for (name, size) in [
        ("#~\0\0", tables.len()),
        ("#Strings\0\0\0\0", strings.len()),
        ("#Blob\0\0\0", blobs.len()),
    ] {
        metadata.extend(offset.to_le_bytes());
        metadata.extend((size as u32).to_le_bytes());
        metadata.extend(name.as_bytes());
        offset += size as u32;
    }
    metadata.extend(tables);
    metadata.extend(strings);
    metadata.extend(blobs);

    // PE32 with header-mapped CLI and metadata RVAs; no methods or code.
    let mut image = vec![0; 0x200];
    image[..2].copy_from_slice(b"MZ");
    image[0x3c] = 0x40;
    image[0x40..0x42].copy_from_slice(b"PE");
    image[0x54] = 224;
    image[0x58..0x5a].copy_from_slice(&0x10bu16.to_le_bytes());
    for (offset, n) in [
        (0x58 + 60, 0x400u32),
        (0x58 + 92, 16),
        (0x58 + 96 + 14 * 8, 0x180),
        (0x188, 0x200),
        (0x18c, metadata.len() as u32),
    ] {
        image[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
    }
    image.extend(metadata);
    let asm = Assembly::load_bytes(image, "fixture").unwrap();
    let mut rt = ScriptRuntime::from_assembly(asm, String::new()).unwrap();
    let this = rt.instantiate("Derived").unwrap().unwrap();
    (rt, this)
}

fn yaml(text: &str) -> Yaml {
    yaml_rust2::YamlLoader::load_from_str(text)
        .unwrap()
        .remove(0)
}

fn elements(rt: &mut ScriptRuntime, this: &Value, field: &str) -> Vec<Value> {
    let value = rt.field_value(this, field).unwrap().unwrap();
    let Some(Object::SzArray(items)) = rt.heap_object(&value) else {
        panic!("expected managed SZARRAY for {field}");
    };
    items.clone()
}

#[test]
fn scene_binds_forward_references_and_reports_rejected_fields() {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    let guid = "abcdef0123456789abcdef0123456789";
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ksp-array-{}-{stamp}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let meta = root.join("Derived.cs.meta");
    fs::write(&meta, format!("guid: {guid}\n")).unwrap();
    let index = GuidIndex::scan(&root);
    fs::remove_file(meta).unwrap();
    fs::remove_dir(root).unwrap();
    let index = index.unwrap();

    let game = GAME_OBJECT.replace("  m_Name:", "  - component: {fileID: 13}\n  m_Name:");
    let text = format!(
        "{game}{TRANSFORM}--- !u!114 &12
MonoBehaviour:
  m_GameObject: {{fileID: 10}}
  m_Script: {{fileID: 11500000, guid: {guid}, type: 3}}
  items: [{{fileID: 13}}, {{fileID: 0}}]
  unknown: [1]
--- !u!114 &13
MonoBehaviour:
  m_GameObject: {{fileID: 10}}
  m_Script: {{fileID: 11500000, guid: {guid}, type: 3}}
  items: [{{fileID: 12}}, {{fileID: 12, guid: {guid}, type: 3}}]
  inherited: [42]
"
    );
    let scene = Scene::from_documents(ksp_assets::unity::parse(&text).unwrap()).unwrap();
    let graph = SceneGraph::from_scene(&scene).unwrap();
    let (mut rt, _) = fixture(&[6, 0x1d, 0x12, 4]); // Base[]
    let report = bind_scene(&mut rt, &scene, &graph, &index).unwrap();
    let [(12, _, first), (13, _, second)] = report.behaviours.as_slice() else {
        panic!("unexpected bindings: {report:?}");
    };
    assert_eq!(
        elements(&mut rt, first, "items"),
        [second.clone(), Value::Null]
    );
    assert_eq!(rt.field_value(second, "items").unwrap(), Some(Value::Null));
    assert_eq!(elements(&mut rt, second, "inherited"), [Value::I4(42)]);
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("has no field unknown"))
    );
    assert!(report.notes.iter().any(|n| n.contains(
        "document 13: field items: serialized array rejected: element 1: external PPtr"
    )));
}

#[test]
fn declared_numeric_widths_and_empty_inherited_arrays() {
    use Value::*;
    for (tag, text, expected) in [
        (2, "[true, 0, false, 1]", vec![I4(1), I4(0), I4(0), I4(1)]),
        (3, "[65]", vec![I4(65)]),
        (4, "[-128]", vec![I4(-128)]),
        (5, "[255]", vec![I4(255)]),
        (6, "[-32768]", vec![I4(-32768)]),
        (7, "[65535]", vec![I4(65535)]),
        (8, "[-2, 3]", vec![I4(-2), I4(3)]),
        (9, "[4294967295]", vec![I4(-1)]),
        (10, "[-1, 4294967296]", vec![I8(-1), I8(4294967296)]),
        (11, "[3]", vec![I8(3)]),
        (12, "[1, 2.5]", vec![R4(1.0), R4(2.5)]),
        (13, "[1.5]", vec![R8(1.5)]),
    ] {
        let (mut rt, this) = fixture(&[6, 0x1d, tag]);
        let mut budget = ArrayBudget::default();
        let docs = HashMap::new();
        assert!(bind_field(&mut rt, &this, "items", &yaml(text), &docs, &mut budget).unwrap());
        assert!(bind_field(&mut rt, &this, "inherited", &yaml("[]"), &docs, &mut budget).unwrap());
        assert_eq!(elements(&mut rt, &this, "items"), expected);
        assert!(elements(&mut rt, &this, "inherited").is_empty());
    }
}

#[test]
fn string_array_is_atomic_and_budgeted() {
    let (mut rt, this) = fixture(&[6, 0x1d, 14]);
    let docs = HashMap::new();
    let mut budget = ArrayBudget::default();
    assert!(
        bind_field(
            &mut rt,
            &this,
            "items",
            &yaml("['one', '']"),
            &docs,
            &mut budget
        )
        .unwrap()
    );
    let old = elements(&mut rt, &this, "items");
    for (v, expected) in old.iter().zip(["one", ""]) {
        assert_eq!(rt.heap_object(v).unwrap().as_str(), Some(expected));
    }
    assert_eq!(budget.string_bytes, 3);
    let marker = rt.alloc_handle();
    for bad in [
        "['one', 2]",
        "['one', null]",
        "[[1]]",
        "'oops'",
        "{fileID: 0}",
    ] {
        assert!(bind_field(&mut rt, &this, "items", &yaml(bad), &docs, &mut budget).is_err());
    }
    budget.string_bytes = MAX_SCENE_ARRAY_STRING_BYTES - 1;
    assert!(bind_field(&mut rt, &this, "items", &yaml("[a,b]"), &docs, &mut budget).is_err());
    assert_eq!(rt.alloc_handle(), marker + 1);
    assert_eq!(elements(&mut rt, &this, "items"), old);
}

#[test]
fn local_references_preserve_identity_and_reject_collisions_or_wrong_types() {
    let (mut rt, this) = fixture(&[6, 0x1d, 0x12, 5]); // TypeRef 1: UnityEngine.GameObject
    let game = rt.alloc_handle();
    let script = this.as_ref().unwrap();
    let docs = HashMap::from([(-4, i64::from(game)), (2, i64::from(script))]);
    rt.host(|host| {
        for (id, class_id, name) in [
            (game, 1, "UnityEngine.GameObject"),
            (script, 114, "Derived"),
        ] {
            host.object_index.insert(
                i64::from(id),
                SceneComponent {
                    class_id,
                    type_fullname: name.into(),
                    game_object_id: -4,
                    managed_obj_id: i64::from(id),
                },
            );
        }
    });
    let mut budget = ArrayBudget::default();
    let valid = yaml("[{fileID: -4}, {fileID: 0}, {fileID: -4}]");
    assert!(bind_field(&mut rt, &this, "items", &valid, &docs, &mut budget).unwrap());
    let marker = rt.alloc_handle();
    for bad in [
        "{fileID: -4, guid: external, type: 3}",
        "{fileID: -4, guid: null}",
        "{fileID: 2}",
        "{fileID: 42}",
        "{fileID: -4, x: 1}",
        "{fileID: -4, type: invalid}",
        "{fileID: '-4'}",
        "-4",
        "null",
    ] {
        let data = yaml(&format!("[{{fileID: -4}}, {bad}]"));
        let err = bind_field(&mut rt, &this, "items", &data, &docs, &mut budget).unwrap_err();
        assert!(err.contains("element 1"), "{err}");
    }
    assert_eq!(rt.alloc_handle(), marker + 1);
    assert_eq!(
        elements(&mut rt, &this, "items"),
        [Value::Ref(game), Value::Null, Value::Ref(game)]
    );
    let base_array = serialized_array(
        &mut rt,
        &[6, 0x1d, 0x12, 4],
        yaml("[{fileID: 2}]").as_vec().unwrap(),
        &docs,
        &mut budget,
    )
    .unwrap();
    assert!(matches!(rt.heap_object(&base_array), Some(Object::SzArray(v)) if v == &[this]));
}

#[test]
fn scalar_and_unknown_fields_do_not_accept_arrays() {
    let (mut rt, this) = fixture(&[6, 8]);
    let docs = HashMap::new();
    let mut budget = ArrayBudget::default();
    assert!(bind_field(&mut rt, &this, "items", &yaml("7"), &docs, &mut budget).unwrap());
    assert!(bind_field(&mut rt, &this, "items", &yaml("[7]"), &docs, &mut budget).is_err());
    assert!(!bind_field(&mut rt, &this, "unknown", &yaml("[7]"), &docs, &mut budget).unwrap());
    assert_eq!(rt.field_i4(&this, "items").unwrap(), Some(7));
    assert_eq!(budget.slots, 0);
}

#[test]
fn invalid_signatures_values_and_oversized_arrays_are_rejected_before_allocation() {
    let (mut rt, _) = fixture(&[6, 8]);
    let docs = HashMap::new();
    let mut budget = ArrayBudget::default();
    let marker = rt.alloc_handle();
    for sig in [
        &[][..],
        &[6, 0x1d],
        &[6, 0x1d, 8, 0],
        &[6, 0x1d, 0x1d, 8],
        &[6, 0x14, 8, 2, 0, 0],
        &[6, 0x1d, 0x11, 4],
        &[6, 0x1d, 0x12, 0],
        &[6, 0x1d, 0x12, 65],
        &[6, 0x1d, 0x12, 0x80, 5],
        &[6, 0x1d, 0x12, 0xc4, 0, 0, 5],
        &[6, 0x1d, 0x12, 5, 0],
        &[6, 0x15, 0x12, 4, 1, 8],
    ] {
        assert!(
            serialized_array(&mut rt, sig, &[], &docs, &mut budget).is_err(),
            "{sig:?}"
        );
    }
    for (tag, bad) in [
        (2, "[2]"),
        (4, "[-129]"),
        (5, "[256]"),
        (8, "[2147483648]"),
        (9, "[-1]"),
        (10, "[1.2]"),
        (11, "[-1]"),
        (12, "[1.0e+100]"),
        (13, "[.nan]"),
        (8, "[[2]]"),
        (8, "[1, true]"),
        (8, "[1, '2']"),
    ] {
        assert!(
            serialized_array(
                &mut rt,
                &[6, 0x1d, tag],
                yaml(bad).as_vec().unwrap(),
                &docs,
                &mut budget
            )
            .is_err(),
            "{bad}"
        );
    }
    let big = vec![Yaml::Integer(0); MAX_ARRAY_LEN + 1];
    assert!(serialized_array(&mut rt, &[6, 0x1d, 8], &big, &docs, &mut budget).is_err());
    assert_eq!(budget.slots, 0);
    budget.slots = MAX_SCENE_ARRAY_ELEMENTS;
    assert!(serialized_array(&mut rt, &[6, 0x1d, 8], &[], &docs, &mut budget).is_err());
    assert_eq!(rt.alloc_handle(), marker + 1);
}
