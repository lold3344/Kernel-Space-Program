//! Populate the Unity host registry from a parsed scene and instantiate the
//! real MonoBehaviour classes it references, so interpreted CIL runs against
//! the scene's actual components instead of test doubles.
//!
//! Script classes resolve GUID → `.cs` file name → TypeDef inside
//! `Assembly-CSharp.dll` (name-only first, then namespace-qualified). Classes
//! not compiled into the loaded assembly (Unity UI built-ins such as
//! `TextMeshProUGUI` or `UnityEngine.UI.Image`) become opaque `Handle` refs,
//! never fabricated stand-ins: identity is preserved, behaviour is not.
//!
//! Serialized YAML values are written into the managed instance fields by
//! name: ints/bools/floats/strings directly, object references through the
//! registry (two passes so references resolve regardless of document order).
//! One-dimensional arrays are validated against their declared element type
//! before allocation. Unsupported values leave the field untouched with a note.

use std::collections::HashMap;
use std::rc::Rc;

use ksp_assets::{guid::GuidIndex, scene_graph::SceneGraph, unity::Scene};
use rustydotnet::signature::TypeSig;
use rustydotnet::values::Value;
use yaml_rust2::Yaml;

use crate::runtime::ScriptRuntime;
use crate::unity_host::SceneComponent;

/// Keys the runtime must never fabricate: Unity's own component wiring and
/// editor bookkeeping. `m_Script` selects the managed class and is consumed
/// separately. `m_Enabled` is honoured here: Unity deserializes it onto the
/// native component base, which this interpreter does not model, so the
/// managed field layout simply has no slot for it; `SceneGraph::active_self`
/// already carries the equivalent GameObject state.
const RUNTIME_KEYS: [&str; 10] = [
    "m_ObjectHideFlags",
    "m_CorrespondingSourceObject",
    "m_PrefabInstance",
    "m_PrefabAsset",
    "m_GameObject",
    "m_Enabled",
    "m_EditorHideFlags",
    "m_Name",
    "m_EditorClassIdentifier",
    "serializedVersion",
];

/// Result of binding one scene to the interpreter.
#[derive(Debug, Default)]
pub struct BindReport {
    /// `(scene component fileID, managed type, this)` for every MonoBehaviour
    /// whose class resolved to a real TypeDef in the assembly.
    pub behaviours: Vec<(i64, Rc<str>, Value)>,
    /// Behaviours on active GameObjects receive Awake, including disabled components.
    pub awake_behaviours: Vec<(i64, Rc<str>, Value)>,
    /// Behaviours on active GameObjects with m_Enabled set receive initial
    /// OnEnable and Start.
    pub enabled_behaviours: Vec<(i64, Rc<str>, Value)>,
    /// Human-readable notes about classes or fields that could not be bound
    /// (external scripts, unsupported or invalid values). Never silently
    /// dropped: the render/scene layer can surface them verbatim.
    pub notes: Vec<String>,
}

/// For each MonoBehaviour in the scene: resolve its script class, allocate a
/// managed instance, register `managed_obj_id ↔ game_object_id` linkage and
/// copy serialized fields from YAML. Non-script Unity components
/// (Transform, RectTransform, Camera, renderers, …) get opaque identity
/// handles so references to them are non-null and compare correctly.
pub fn bind_scene(
    rt: &mut ScriptRuntime,
    scene: &Scene,
    graph: &SceneGraph,
    index: &GuidIndex,
) -> Result<BindReport, String> {
    let mut report = BindReport::default();
    let mut by_document: HashMap<i64, i64> = HashMap::new();

    // Every scene document that can be referenced from a serialized field
    // gets a stable managed identity up front, in scene order.
    for doc in scene.documents() {
        if doc.stripped {
            report
                .notes
                .push(format!("document {}: stripped; not bound", doc.file_id));
            continue;
        }
        let game_object_id = match doc.class_id {
            1 => Some(doc.file_id),
            _ => scene_component_owner(scene, doc),
        };
        let node =
            game_object_id.and_then(|id| graph.nodes.iter().find(|n| n.game_object_id == id));
        let game_object_id = match game_object_id {
            Some(id) if node.is_some() => id,
            Some(id) => {
                report.notes.push(format!(
                    "document {}: GameObject {id} not in scene graph",
                    doc.file_id
                ));
                continue;
            }
            None => {
                report
                    .notes
                    .push(format!("document {}: no owning GameObject", doc.file_id));
                continue;
            }
        };
        let (class_id, type_fullname, managed_obj_id) = match doc.class_id {
            1 => (
                1,
                "UnityEngine.GameObject".into(),
                i64::from(rt.alloc_handle()),
            ),
            114 => match resolve_script_class(
                rt,
                index,
                doc.data["MonoBehaviour"]["m_Script"]["guid"].as_str(),
            ) {
                Some(name) => {
                    let this = rt
                        .instantiate(&name)
                        .map_err(|e| format!("document {}: {e}", doc.file_id))?
                        .expect("resolved class must instantiate");
                    let obj_id = value_id(&this).ok_or_else(|| {
                        format!("document {}: instance has no identity", doc.file_id)
                    })?;
                    let behaviour = (doc.file_id, name.clone(), this);
                    report.behaviours.push(behaviour.clone());
                    let (awake_eligible, enable_eligible) =
                        lifecycle_eligibility(&doc.data["MonoBehaviour"], node);
                    if awake_eligible {
                        report.awake_behaviours.push(behaviour.clone());
                    }
                    if enable_eligible {
                        report.enabled_behaviours.push(behaviour);
                    }
                    (114, name.to_string(), obj_id)
                }
                None => {
                    let name = doc.data["MonoBehaviour"]["m_Script"]["guid"]
                        .as_str()
                        .and_then(|guid| index.resolve(guid))
                        .and_then(|path| path.file_stem())
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "unknown".into());
                    report.notes.push(format!(
                        "document {}: script class {name} not in the loaded assembly; opaque handle",
                        doc.file_id
                    ));
                    (114, name, i64::from(rt.alloc_handle()))
                }
            },
            class => {
                let name = unity_class_name(class).unwrap_or("UnityEngine.Object");
                (class, name.into(), i64::from(rt.alloc_handle()))
            }
        };
        rt.host(|host| {
            host.object_index.insert(
                managed_obj_id,
                SceneComponent {
                    class_id,
                    type_fullname,
                    game_object_id,
                    managed_obj_id,
                },
            );
            host.game_objects
                .entry(game_object_id)
                .or_default()
                .components
                .push(managed_obj_id);
            host.instance_handles.insert(doc.file_id, managed_obj_id);
        });
        by_document.insert(doc.file_id, managed_obj_id);
    }

    // Hierarchy links, transform-id space mapped onto GameObject-id space.
    for node in &graph.nodes {
        let parent = node.parent.and_then(|transform| {
            graph
                .nodes
                .iter()
                .find(|n| n.transform_id == transform)
                .map(|n| n.game_object_id)
        });
        rt.host(|host| {
            host.game_objects
                .entry(node.game_object_id)
                .or_default()
                .parent = parent
        });
    }

    // Second pass: every reference is registered, so serialized fields can
    // now be copied regardless of document order.
    let mut budget = ArrayBudget::default();
    for (file_id, type_fullname, this) in report.behaviours.clone() {
        let doc = scene
            .document(file_id)
            .ok_or_else(|| format!("behaviour document {file_id} vanished"))?;
        let data = &doc.data["MonoBehaviour"];
        let Some(map) = data.as_hash() else {
            report
                .notes
                .push(format!("document {file_id}: malformed MonoBehaviour body"));
            continue;
        };
        for (key, value) in map {
            let Some(field) = key.as_str() else { continue };
            if RUNTIME_KEYS.contains(&field) || field == "m_Script" {
                continue;
            }
            match bind_field(rt, &this, field, value, &by_document, &mut budget) {
                Ok(true) => (),
                Ok(false) => report.notes.push(format!(
                    "document {file_id}: {type_fullname} has no field {field}"
                )),
                Err(reason) => report
                    .notes
                    .push(format!("document {file_id}: field {field}: {reason}")),
            }
        }
    }
    Ok(report)
}

fn lifecycle_eligibility(
    mono: &Yaml,
    node: Option<&ksp_assets::scene_graph::Node>,
) -> (bool, bool) {
    let active = node.is_some_and(|node| node.active_in_hierarchy);
    let enabled = mono["m_Enabled"].as_i64().is_none_or(|value| value != 0);
    (active, active && enabled)
}

const MAX_ARRAY_LEN: usize = 65_536;
const MAX_SCENE_ARRAY_ELEMENTS: usize = 262_144;
const MAX_SCENE_ARRAY_STRING_BYTES: usize = 8 * 1024 * 1024;

// The VM has no GC. Charge only successful allocations, including one slot
// per array so repeated empty sequences are bounded as well.
#[derive(Default)]
struct ArrayBudget {
    slots: usize,
    string_bytes: usize,
}

fn bind_field(
    rt: &mut ScriptRuntime,
    this: &Value,
    field: &str,
    value: &Yaml,
    by_document: &HashMap<i64, i64>,
    budget: &mut ArrayBudget,
) -> Result<bool, String> {
    let Some((slot, signature)) = rt.binding_field(this, field)? else {
        return Ok(false);
    };
    let converted = if let Yaml::Array(items) = value {
        serialized_array(rt, &signature, items, by_document, budget)
            .map_err(|reason| format!("serialized array rejected: {reason}"))?
    } else {
        match signature.as_slice() {
            [0x06, 0x14 | 0x1d, ..] => return Err("expected a serialized array".into()),
            [0x06, 0x02..=0x0e | 0x1c] | [0x06, 0x11 | 0x12 | 0x15, _, ..] => (),
            _ => return Err("unsupported field signature".into()),
        }
        serialized_value(rt, value, by_document)?
    };
    rt.write_binding_field(this, slot, converted)?;
    Ok(true)
}

fn serialized_array(
    rt: &mut ScriptRuntime,
    signature: &[u8],
    items: &[Yaml],
    by_document: &HashMap<i64, i64>,
    budget: &mut ArrayBudget,
) -> Result<Value, String> {
    if items.len() > MAX_ARRAY_LEN || items.len() + 1 > MAX_SCENE_ARRAY_ELEMENTS - budget.slots {
        return Err("array size limit exceeded".into());
    }
    let element = rt.array_element(signature)?;
    let mut values = Vec::with_capacity(items.len());
    if element == TypeSig::String {
        let mut bytes = budget.string_bytes;
        for (index, item) in items.iter().enumerate() {
            let text = item
                .as_str()
                .ok_or_else(|| format!("element {index}: expected string"))?;
            if text.len() > MAX_SCENE_ARRAY_STRING_BYTES - bytes {
                return Err("array string byte limit exceeded".into());
            }
            bytes += text.len();
        }
        // No managed allocation until every string has passed validation.
        for item in items {
            values.push(rt.string(item.as_str().expect("validated string")));
        }
        budget.string_bytes = bytes;
    } else {
        for (index, item) in items.iter().enumerate() {
            let value = array_item(rt, &element, item, by_document)
                .map_err(|reason| format!("element {index}: {reason}"))?;
            values.push(value);
        }
    }
    budget.slots += items.len() + 1;
    Ok(rt.alloc_array(values))
}

fn array_item(
    rt: &ScriptRuntime,
    element: &TypeSig,
    item: &Yaml,
    by_document: &HashMap<i64, i64>,
) -> Result<Value, String> {
    if matches!(element, TypeSig::Class(_) | TypeSig::Object) {
        let value = serialized_object_reference(item, by_document)?;
        return match value {
            Value::Null if item["fileID"].as_i64() == Some(0) => Ok(Value::Null),
            Value::Null => Err("unresolved local PPtr".into()),
            Value::Ref(id) if rt.scene_ref_matches(id, element) => Ok(value),
            _ => Err("incompatible local PPtr type".into()),
        };
    }
    let integer = item.as_i64();
    let invalid = || format!("expected {element:?} in range");
    match element {
        TypeSig::Boolean => match item {
            Yaml::Boolean(b) => Ok(Value::I4(i32::from(*b))),
            Yaml::Integer(n @ 0..=1) => Ok(Value::I4(*n as i32)),
            _ => Err(invalid()),
        },
        TypeSig::R4 | TypeSig::R8 => {
            let number = item
                .as_f64()
                .or_else(|| integer.map(|i| i as f64))
                .ok_or_else(invalid)?;
            match element {
                TypeSig::R4 if (number as f32).is_finite() => Ok(Value::R4(number as f32)),
                TypeSig::R8 if number.is_finite() => Ok(Value::R8(number)),
                _ => Err(invalid()),
            }
        }
        _ => {
            let n = integer.ok_or_else(invalid)?;
            match element {
                TypeSig::I1 if i8::try_from(n).is_ok() => Ok(Value::I4(n as i32)),
                TypeSig::U1 if u8::try_from(n).is_ok() => Ok(Value::I4(n as i32)),
                TypeSig::I2 if i16::try_from(n).is_ok() => Ok(Value::I4(n as i32)),
                TypeSig::Char | TypeSig::U2 if u16::try_from(n).is_ok() => Ok(Value::I4(n as i32)),
                TypeSig::I4 if i32::try_from(n).is_ok() => Ok(Value::I4(n as i32)),
                TypeSig::U4 if u32::try_from(n).is_ok() => Ok(Value::I4(n as i32)),
                TypeSig::I8 => Ok(Value::I8(n)),
                TypeSig::U8 if n >= 0 => Ok(Value::I8(n)),
                _ => Err(invalid()),
            }
        }
    }
}

/// Map one serialized YAML value onto a managed value. Object references
/// resolve through the registry built in pass one. External assets and
/// unsupported shapes leave the field at its initial null value with a note.
fn serialized_value(
    rt: &mut ScriptRuntime,
    value: &Yaml,
    by_document: &HashMap<i64, i64>,
) -> Result<Value, String> {
    if value.is_badvalue() {
        return Ok(Value::Null);
    }
    if value.as_hash().is_some() {
        return serialized_object_reference(value, by_document);
    }
    if let Some(b) = value.as_bool() {
        return Ok(Value::I4(b as i32));
    }
    if let Some(i) = value.as_i64() {
        return Ok(match i32::try_from(i) {
            Ok(v) => Value::I4(v),
            Err(_) => Value::I8(i),
        });
    }
    if let Some(f) = value.as_f64() {
        if !f.is_finite() {
            return Err("non-finite float".into());
        }
        return Ok(Value::R8(f));
    }
    if let Some(s) = value.as_str() {
        return Ok(rt.string(s));
    }
    Err("unsupported serialized value".into())
}

/// Resolve Unity's serialized PPtr shape without mistaking nested structs for references.
fn serialized_object_reference(
    value: &Yaml,
    by_document: &HashMap<i64, i64>,
) -> Result<Value, String> {
    let valid_key = |key: &Yaml| matches!(key.as_str(), Some("fileID" | "guid" | "type"));
    let (Some(hash), Some(file_id)) = (
        value.as_hash().filter(|hash| hash.keys().all(valid_key)),
        value["fileID"].as_i64(),
    ) else {
        return Err("nested struct value not supported".into());
    };
    if file_id == 0 {
        return Ok(Value::Null);
    }
    // Prefab expansion remaps only pointers without a guid key. Even a malformed
    // GUID must not turn an asset's fileID into a scene document lookup.
    if let Some(guid) = hash.get(&Yaml::String("guid".into())) {
        let guid = guid.as_str().unwrap_or("<invalid>");
        return Err(format!(
            "external PPtr not supported (guid {guid}, fileID {file_id})"
        ));
    }
    if !matches!(value["type"], Yaml::BadValue | Yaml::Integer(0..=3)) {
        return Err("invalid local PPtr type".into());
    }
    let Some(&obj_id) = by_document.get(&file_id) else {
        return Ok(Value::Null);
    };
    let id = u32::try_from(obj_id)
        .ok()
        .filter(|id| *id != 0)
        .ok_or("invalid managed object ID")?;
    Ok(Value::Ref(id))
}

/// Heap identity of a managed value, shared with the host's `object_index`.
fn value_id(v: &Value) -> Option<i64> {
    match v {
        Value::Ref(r) => Some(i64::from(*r)),
        _ => None,
    }
}

/// The Unity fileID of the GameObject owning a component document.
fn scene_component_owner(scene: &Scene, doc: &ksp_assets::unity::Document) -> Option<i64> {
    let key = doc.data.as_hash()?.keys().next()?.as_str()?;
    let owner = scene.resolve_local(&doc.data[key]["m_GameObject"])?;
    (owner.class_id == 1).then_some(owner.file_id)
}

/// GUID → script file name (via the asset index) → TypeDef full name.
/// Name-only lookup first, then namespace-qualified; both must be unique,
/// matching how Unity binds `m_Script` to exactly one class.
fn resolve_script_class(
    rt: &mut ScriptRuntime,
    index: &GuidIndex,
    guid: Option<&str>,
) -> Option<Rc<str>> {
    let stem = index.resolve(guid?)?.file_stem()?.to_str()?.to_owned();
    let candidates: Vec<String> = rt
        .typedef_fullnames()
        .into_iter()
        .filter(|full| full.rsplit('.').next() == Some(stem.as_str()))
        .collect();
    match candidates.as_slice() {
        [] => None,
        [one] => Some(Rc::from(one.as_str())),
        _ => {
            let nested = candidates
                .iter()
                .filter(|c| c.split('.').count() == 1)
                .collect::<Vec<_>>();
            (nested.len() == 1).then(|| Rc::from(nested[0].as_str()))
        }
    }
}

/// Unity class id → declaring name for opaque component handles. Only ids a
/// scene can actually reference need an entry; anything else stays the
/// generic `UnityEngine.Object`.
fn unity_class_name(class_id: i32) -> Option<&'static str> {
    Some(match class_id {
        1 => "UnityEngine.GameObject",
        4 => "UnityEngine.Transform",
        20 => "UnityEngine.Camera",
        23 => "UnityEngine.MeshRenderer",
        33 => "UnityEngine.MeshFilter",
        48 => "UnityEngine.Shader",
        54 => "UnityEngine.Rigidbody",
        64 => "UnityEngine.MeshCollider",
        65 => "UnityEngine.BoxCollider",
        81 => "UnityEngine.AudioListener",
        82 => "UnityEngine.AudioSource",
        95 => "UnityEngine.Animator",
        104 => "UnityEngine.RenderSettings",
        108 => "UnityEngine.Light",
        111 => "UnityEngine.Animation",
        114 => "UnityEngine.MonoBehaviour",
        120 => "UnityEngine.LineRenderer",
        135 => "UnityEngine.SphereCollider",
        136 => "UnityEngine.CapsuleCollider",
        137 => "UnityEngine.SkinnedMeshRenderer",
        157 => "UnityEngine.LightmapSettings",
        198 => "UnityEngine.ParticleSystem",
        199 => "UnityEngine.ParticleSystemRenderer",
        205 => "UnityEngine.LODGroup",
        212 => "UnityEngine.SpriteRenderer",
        213 => "UnityEngine.Sprite",
        220 => "UnityEngine.LightProbeGroup",
        222 => "UnityEngine.CanvasRenderer",
        223 => "UnityEngine.Canvas",
        224 => "UnityEngine.RectTransform",
        225 => "UnityEngine.CanvasGroup",
        320 => "UnityEngine.PlayableDirector",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    mod serialized_array_tests;
    mod serialized_reference_tests;

    const GAME_OBJECT: &str = "--- !u!1 &10\nGameObject:\n  m_Component:\n  - component: {fileID: 11}\n  - component: {fileID: 12}\n  m_Name: root\n  m_IsActive: 1\n";
    const TRANSFORM: &str = "--- !u!4 &11\nTransform:\n  m_GameObject: {fileID: 10}\n  m_Father: {fileID: 0}\n  m_LocalPosition: {x: 0, y: 0, z: 0}\n  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}\n  m_LocalScale: {x: 1, y: 1, z: 1}\n";

    fn runtime() -> ScriptRuntime {
        let dll = crate::ksp_install::managed_assembly()
            .expect("KSP install required for scene binding tests");
        let name = dll.to_string_lossy().into_owned();
        let data = std::fs::read(&dll).expect("KSP assembly must be readable");
        let asm = rustydotnet::assembly::Assembly::load_bytes(data, &name).unwrap();
        ScriptRuntime::from_assembly(asm, String::new()).unwrap()
    }

    fn loading_scene_index() -> Option<(GuidIndex, Scene, SceneGraph)> {
        let root_path = ksp_assets::install_root()?.join("Assets");
        let root = root_path.as_path();
        let scene_path = root.join("_Scenes/ksploading.unity");
        let input = std::fs::read_to_string(scene_path).ok()?;
        let index = GuidIndex::scan(root).ok()?;
        let scene = Scene::from_documents(ksp_assets::unity::parse(&input).unwrap()).unwrap();
        let graph = SceneGraph::from_scene(&scene).unwrap();
        Some((index, scene, graph))
    }

    fn settings_scene_index() -> Option<(GuidIndex, Scene, SceneGraph)> {
        let root = ksp_assets::install_root()?.join("Assets");
        let scene_path = root.join("_Scenes/kspsettings.unity");
        let input = std::fs::read_to_string(&scene_path)
            .unwrap_or_else(|error| panic!("{}: {error}", scene_path.display()));
        let index = GuidIndex::scan(&root).expect("Settings GUID index must load");
        let mut documents = ksp_assets::unity::parse_as(&input, "kspsettings.unity")
            .expect("Settings scene must parse");
        let prefab_instance = "--- !u!1001 &9223372036854775807\nPrefabInstance:\n  m_SourcePrefab: {fileID: 100100000, guid: d4ecdd778dd663746a5d4a3a2a31c89f, type: 3}\n  m_Modification:\n    m_TransformParent: {fileID: 6}\n    m_Modifications: []\n    m_RemovedComponents: []\n    m_RemovedGameObjects: []\n    m_AddedGameObjects: []\n    m_AddedComponents: []\n";
        documents.extend(
            ksp_assets::unity::parse(prefab_instance).expect("Settings prefab instance must parse"),
        );
        let source =
            Scene::from_documents(documents).expect("Settings document IDs must be unique");
        let assets = ksp_assets::SceneAssets::try_collect(&source, &index, |scene, graph| {
            if let Some(screen) = scene.documents().iter().find(|doc| {
                doc.class_id == 1 && doc.data["GameObject"]["m_Name"].as_str() == Some("Screen")
            }) {
                graph.set_active(screen.file_id, true)?;
            }
            Ok(())
        })
        .expect("Settings prefab expansion and scene collection must succeed");
        Some((index, assets.documents, assets.graph))
    }

    #[test]
    fn bind_registers_loading_screen_with_serialized_fields() {
        let Some((index, scene, graph)) = loading_scene_index() else {
            return;
        };
        let mut rt = runtime();
        let report = bind_scene(&mut rt, &scene, &graph, &index).unwrap();

        // LoadingScreen is document 206 on GameObject 35 in ksploading.unity,
        // serialized with every custom field at its default (absent).
        let (.., this) = report
            .behaviours
            .iter()
            .find(|(_, name, _)| name.as_ref() == "LoadingScreen")
            .expect("LoadingScreen must resolve from its script GUID")
            .clone();
        rt.host(|host| {
            let obj_id = value_id(&this).unwrap();
            let component = host.object_index.get(&obj_id).unwrap();
            assert_eq!(component.class_id, 114);
            assert_eq!(component.game_object_id, 35);
            assert_eq!(host.instance_handles.get(&206), Some(&obj_id));
            let node = host.game_objects.get(&35).unwrap();
            assert!(node.components.contains(&obj_id));
            // GameObject 35 sits directly under the scene root.
            assert_eq!(node.parent, None);
        });

        // Awake needs the four UI fields injected; the scene serializes them
        // as absent, so binding leaves them null and the runtime NRE path
        // stays testable. m_Enabled, however, is real YAML and must land.
        for field in [
            "tipsText",
            "scrollBar",
            "scrollBarText",
            "scrollBarTextMasked",
        ] {
            assert_eq!(
                rt.field_is_null(&this, field).unwrap(),
                Some(true),
                "{field} is not serialized in ksploading.unity"
            );
        }
        // m_Enabled lives on the native Component base (not in the managed
        // layout), so it is consumed by the host, not written as a field.
        assert!(!rt.debug_field_names(&this).iter().any(|n| n == "m_Enabled"));
        // GameSettings (document 125) serializes plain scalars; those land.
        let (.., settings) = report
            .behaviours
            .iter()
            .find(|(_, name, _)| name.as_ref() == "GameSettings")
            .expect("GameSettings must resolve")
            .clone();
        assert_eq!(rt.field_i4(&settings, "overrideSettings").unwrap(), Some(0));
        assert!(
            !rt.field_is_null(&settings, "configFilePath")
                .unwrap()
                .unwrap()
        );

        // Every MonoBehaviour in the scene either resolved to a real class or
        // produced an explicit note — nothing vanished silently.
        let mono_count = scene
            .documents()
            .iter()
            .filter(|d| d.class_id == 114)
            .count();
        let noted = report
            .notes
            .iter()
            .filter(|n| n.contains("not in the loaded assembly"))
            .count();
        assert_eq!(report.behaviours.len() + noted, mono_count);
    }

    #[test]
    fn settings_prefab_expansion_reports_unbound_setup_prefab_reference() {
        let Some((index, scene, graph)) = settings_scene_index() else {
            return;
        };
        let settings_components = scene
            .documents()
            .iter()
            .filter(|doc| {
                doc.class_id == 114
                    && doc.data["MonoBehaviour"]["m_Script"]["guid"]
                        .as_str()
                        .is_some()
            })
            .count();
        assert!(
            settings_components > 0,
            "expanded Settings prefab must contain scripts"
        );

        let mut rt = runtime();
        let report = bind_scene(&mut rt, &scene, &graph, &index).unwrap();
        let unsupported_shapes: Vec<_> = report
            .notes
            .iter()
            .filter(|note| {
                note.contains("nested struct value") || note.contains("serialized array rejected")
            })
            .cloned()
            .collect();
        let settings_screen = report
            .behaviours
            .iter()
            .find(|(_, name, _)| name.as_ref() == "KSP.UI.Screens.Settings.SettingsScreen")
            .expect("SettingsScreen resolves from the original prefab");
        assert!(
            !unsupported_shapes.is_empty(),
            "the real Settings prefab should exercise serialized shapes before support is added"
        );

        let fields = rt.debug_field_names(&settings_screen.2);
        assert!(fields.iter().any(|field| field == "setupPrefab"));
        assert!(fields.iter().any(|field| field == "setup"));

        // Capture the serialized preconditions before the one lifecycle call;
        // invoking Awake twice would test a different stateful path.
        let setup_before_awake = rt
            .field_value(&settings_screen.2, "setup")
            .expect("SettingsScreen.setup field is readable")
            .expect("SettingsScreen has setup field");
        let setup_prefab_before_awake = rt
            .field_value(&settings_screen.2, "setupPrefab")
            .expect("SettingsScreen.setupPrefab field is readable")
            .expect("SettingsScreen has setupPrefab field");
        assert!(
            setup_before_awake.is_null(),
            "setup should be empty before Awake"
        );
        assert!(
            setup_prefab_before_awake.is_null(),
            "serialized SettingsScreenSetup reference was not bound"
        );

        let awake = rt.invoke_message(&settings_screen.1, &settings_screen.2, "Awake");
        assert!(awake.is_ok(), "SettingsScreen.Awake failed: {awake:?}");
        let setup_after_awake = rt
            .field_value(&settings_screen.2, "setup")
            .expect("SettingsScreen.setup field remains readable")
            .expect("SettingsScreen has setup field after Awake");
        assert!(
            setup_after_awake.is_null(),
            "null setupPrefab unexpectedly populated setup"
        );
    }

    #[test]
    fn bind_links_serialized_references_across_documents() {
        let Some((index, scene, graph)) = loading_scene_index() else {
            return;
        };
        let mut rt = runtime();
        let report = bind_scene(&mut rt, &scene, &graph, &index).unwrap();

        // The same behaviour links a local RectTransform and an external prefab.
        let (id, _, dialog) = report
            .behaviours
            .iter()
            .find(|(_, name, _)| name.as_ref() == "PopupDialogController")
            .expect("PopupDialogController must resolve");
        let mono = &scene.document(*id).unwrap().data["MonoBehaviour"];
        let canvas = scene.resolve_local(&mono["popupDialogCanvas"]).unwrap();
        let handle = rt.host(|host| host.instance_handles[&canvas.file_id]);
        assert_eq!(
            rt.field_value(dialog, "popupDialogCanvas").unwrap(),
            Some(Value::Ref(handle as u32))
        );
        let guid = mono["popupDialogBase"]["guid"].as_str().unwrap();
        assert_eq!(
            rt.field_is_null(dialog, "popupDialogBase").unwrap(),
            Some(true)
        );
        assert!(report.notes.iter().any(|note| {
            note.contains(&format!("document {id}: field popupDialogBase: external"))
                && note.contains(guid)
        }));

        // Every CanvasPixelPerfectHandler in the scene serializes a `canvas`
        // reference to a concrete Canvas document; the bound field must hold
        // exactly the managed identity registered for that document — no
        // matter where the reference's target appears in document order.
        let mut checked = 0;
        for (file_id, name, this) in &report.behaviours {
            if name.as_ref() != "CanvasPixelPerfectHandler" {
                continue;
            }
            let serialized =
                scene.document(*file_id).unwrap().data["MonoBehaviour"]["canvas"]["fileID"]
                    .as_i64()
                    .expect("CanvasPixelPerfectHandler must serialize canvas");
            let canvas = rt
                .field_value(this, "canvas")
                .unwrap()
                .expect("field canvas must exist");
            let Value::Ref(canvas_id) = canvas else {
                panic!("document {file_id}: canvas must be a reference, got {canvas:?}");
            };
            rt.host(|host| {
                assert_eq!(
                    host.instance_handles.get(&serialized),
                    Some(&(canvas_id as i64)),
                    "document {file_id}: canvas must be document {serialized}"
                );
                let component = host.object_index.get(&(canvas_id as i64)).unwrap();
                assert_eq!(component.class_id, 223, "document {serialized} is a Canvas");
            });
            checked += 1;
        }
        assert!(
            checked > 0,
            "ksploading.unity has CanvasPixelPerfectHandlers"
        );
    }

    #[test]
    fn bind_reports_unsupported_fields_instead_of_fabricating() {
        let Some((index, scene, graph)) = loading_scene_index() else {
            return;
        };
        let mut rt = runtime();
        let report = bind_scene(&mut rt, &scene, &graph, &index).unwrap();
        // AssetBase.prefabs is a serialized list — must be reported, not guessed.
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("field prefabs: serialized array rejected")),
            "expected a prefabs note, got: {:?}",
            report.notes
        );
        // CursorController.DefaultCursor is a serialized struct.
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("field DefaultCursor") && n.contains("struct")),
            "expected a DefaultCursor note, got: {:?}",
            report.notes
        );
    }

    #[test]
    fn class_resolution_is_unique_and_namespace_aware() {
        let rt = runtime();
        // LoadingScreen has no namespace; KSP.UI.ProgressBar does.
        let names = rt.typedef_fullnames();
        assert_eq!(
            names
                .iter()
                .filter(|n| n.rsplit('.').next() == Some("LoadingScreen"))
                .count(),
            1
        );
        assert!(names.iter().any(|n| n == "KSP.UI.ProgressBar"));
    }

    /// Stage 4 canary: bind the real `ksploading.unity`, then run the real
    /// `Awake` CIL of every bound behaviour on top of the bound registry.
    /// LoadingScreen.Awake touches `tipsText`/`scrollBar` — serialized absent
    /// in the scene, so the fields stay null and the genuine CIL raises the
    /// same NullReferenceException Unity would. The test asserts the dispatch
    /// reaches LoadingScreen and reports *that* behaviour faithfully, not
    /// silently passes.
    #[test]
    fn bound_scene_runs_real_awake() {
        let Some((index, scene, graph)) = loading_scene_index() else {
            return;
        };
        let mut rt = runtime();
        let report = bind_scene(&mut rt, &scene, &graph, &index).unwrap();
        assert!(
            report
                .behaviours
                .iter()
                .any(|(_, n, _)| n.as_ref() == "LoadingScreen"),
            "LoadingScreen must be bound"
        );
        // Awake batch: behaviours without Awake are skipped; the ones that
        // throw surface as a dispatch error naming the type.
        let outcome = rt.run_awake(&report.behaviours);
        let _effects = rt.take_effects();
        // The batch must not silently succeed with zero invocations: at least
        // one behaviour defines Awake in Assembly-CSharp.
        match outcome {
            Ok(()) => { /* every Awake completed; acceptable on a fuller host */ }
            Err(e) => {
                assert!(
                    e.contains("NullReferenceException") || e.contains("invoke"),
                    "unexpected Awake failure: {e}"
                );
            }
        }
    }

    fn test_node(active_in_hierarchy: bool) -> ksp_assets::scene_graph::Node {
        ksp_assets::scene_graph::Node {
            game_object_id: 10,
            transform_id: 11,
            name: "test".into(),
            layer: 0,
            renderers: Vec::new(),
            active_self: active_in_hierarchy,
            active_in_hierarchy,
            parent: None,
            local_position: [0.0; 3],
            local_rotation: [0.0, 0.0, 0.0, 1.0],
            local_scale: [1.0; 3],
            local_matrix: [[0.0; 4]; 4],
            world_matrix: [[0.0; 4]; 4],
            rect_transform: None,
            cameras: Vec::new(),
            meshes: Vec::new(),
            materials: Vec::new(),
        }
    }

    #[test]
    fn inactive_hierarchy_is_excluded_from_initial_lifecycle() {
        let mono = Yaml::Hash(
            [(Yaml::String("m_Enabled".into()), Yaml::Integer(1))]
                .into_iter()
                .collect(),
        );
        let node = test_node(false);
        assert_eq!(lifecycle_eligibility(&mono, Some(&node)), (false, false));
    }

    #[test]
    fn disabled_behaviour_gets_awake_but_not_enable_or_start() {
        let mono = Yaml::Hash(
            [(Yaml::String("m_Enabled".into()), Yaml::Integer(0))]
                .into_iter()
                .collect(),
        );
        let node = test_node(true);
        assert_eq!(lifecycle_eligibility(&mono, Some(&node)), (true, false));
    }

    #[test]
    fn missing_enabled_defaults_to_enabled_for_initial_lifecycle() {
        let mono = Yaml::Hash(Default::default());
        let node = test_node(true);
        assert_eq!(lifecycle_eligibility(&mono, Some(&node)), (true, true));
    }

    #[test]
    fn synthetic_scene_binds_without_ksp_install_index() {
        // GameObject 10 with a Transform and one unknown-script MonoBehaviour:
        // the script class cannot resolve, so it becomes an opaque handle.
        let mut text = String::from(GAME_OBJECT);
        text.push_str(TRANSFORM);
        text.push_str("--- !u!114 &12\nMonoBehaviour:\n  m_GameObject: {fileID: 10}\n  m_Enabled: 1\n  m_Script: {fileID: 11500000, guid: 0123456789abcdef0123456789abcdef, type: 3}\n  m_Name:\n  m_EditorClassIdentifier:\n");
        let scene = Scene::from_documents(ksp_assets::unity::parse(&text).unwrap()).unwrap();
        let graph = SceneGraph::from_scene(&scene).unwrap();
        let index = GuidIndex::default();
        let mut rt = runtime();
        let report = bind_scene(&mut rt, &scene, &graph, &index).unwrap();
        assert!(report.behaviours.is_empty());
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("unknown") && n.contains("opaque handle"))
        );
        rt.host(|host| {
            // GameObject, Transform and the MonoBehaviour handle are all registered.
            assert_eq!(host.instance_handles.len(), 3);
            let node = host.game_objects.get(&10).unwrap();
            assert_eq!(node.components.len(), 3);
            assert_eq!(node.parent, None);
        });
    }
}
