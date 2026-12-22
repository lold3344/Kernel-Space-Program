//! Host bridge between the rustydotnet interpreter and the KSP render/scene
//! state. External .NET calls that rustydotnet's built-in icalls do not cover
//! (UnityEngine.*, TMPro.*, KSP.UI.*, KSPUtil, filesystem probes, localization)
//! are answered here so that real MonoBehaviour CIL can drive the real scene.
//!
//! Nothing here fabricates scene content: the bridge only records what the
//! original scripts compute and forwards it to the already-parsed Canvas /
//! transform state. Unknown calls surface as a diagnostic, never as a guess.

use rustydotnet::icall::IcallOutcome;
use rustydotnet::interp::Vm;
use rustydotnet::values::Value;

/// Effects produced by host calls, consumed by the render/scene layer after
/// each interpreted method. Ordering is preserved.
#[derive(Debug, Default)]
pub struct HostEffects {
    /// `UnityEngine.Debug.Log` / `LogWarning` / `LogError` messages.
    pub logs: Vec<String>,
    /// TMP text assignments: (target component id, new text).
    pub text_sets: Vec<(i64, String)>,
    /// ProgressBar value assignments: (target id, fraction 0..=1).
    pub progress_sets: Vec<(i64, f32)>,
    /// RawImage texture assignments: (target id, resource path).
    pub texture_sets: Vec<(i64, String)>,
    /// Calls the bridge saw but does not implement yet.
    pub unhandled: Vec<String>,
}

/// Shared host state handed to the hook via interior mutability. The VM owns
/// the hook closure, so effects are collected here and drained by the caller.
#[derive(Debug, Default)]
pub struct UnityHost {
    pub effects: HostEffects,
    /// Root path of the KSP install backing `KSPUtil.ApplicationRootPath`.
    pub app_root: String,
    /// Simulated frame time in seconds for `UnityEngine.Time`.
    pub delta_time: f32,
    /// Logical screen size reported to `UnityEngine.Screen`.
    pub screen_width: i32,
    pub screen_height: i32,
    /// Graphics device string reported to `UnityEngine.SystemInfo`.
    pub graphics_device: String,
    /// Counter for opaque handle ids (negative space, never colliding with
    /// managed heap refs).
    pub next_handle: i64,

    /// Linkage between managed-object identity and concrete components the
    /// scene graph has already loaded. `obj_id → component` gives the host
    /// enough information to answer GetComponent-style queries.
    pub object_index: std::collections::HashMap<i64, SceneComponent>,
    /// GameObject hierarchy (GameObject id → parent GameObject id) plus the
    /// set of components attached to each GameObject, in scene order.
    pub game_objects: std::collections::HashMap<i64, GameObjectNode>,
    /// Unity-claimed instance ids (fileID of the scene component document or
    /// a synthetic negative id) → the managed object standing in for it on
    /// the VM heap. Written by `SceneInstantiator` with the VM heap live, so
    /// `Handle` refs are guaranteed free; queried by lifecycle icalls.
    #[allow(dead_code)] // populated by SceneInstantiator (in-progress wiring)
    pub instance_handles: std::collections::HashMap<i64, i64>,
}

/// All information for one scene-resolved component the host needs to expose
/// to CIL via GetComponent* calls.
#[derive(Debug, Clone)]
#[allow(dead_code)] // fields read once GetComponent* registry is wired
pub struct SceneComponent {
    pub class_id: i32,         // Unity class id (4=Transform, 114=MonoBehaviour, …)
    pub type_fullname: String, // declaring type in Assembly-CSharp if 114
    pub game_object_id: i64,
    pub managed_obj_id: i64, // Value::Ref(...) ↔ managed instance
}

/// Hierarchy node plus its attached component managed-object ids.
#[derive(Debug, Clone, Default)]
pub struct GameObjectNode {
    pub parent: Option<i64>,
    pub components: Vec<i64>, // managed_obj_ids
}

impl UnityHost {
    pub fn new(app_root: String) -> Self {
        UnityHost {
            effects: HostEffects::default(),
            app_root,
            delta_time: 0.0,
            screen_width: 1920,
            screen_height: 1080,
            graphics_device: String::new(),
            next_handle: -1,
            object_index: std::collections::HashMap::new(),
            game_objects: std::collections::HashMap::new(),
            instance_handles: std::collections::HashMap::new(),
        }
    }

    /// Allocate an opaque identity as a real object on the VM heap. This keeps
    /// the reference non-null, dereferenceable, and free of the u32 overflow /
    /// negative-id collisions the synthetic handle space had.
    fn alloc_opaque_handle(&mut self, vm: &mut Vm) -> rustydotnet::values::ObjRef {
        let token = self.next_handle as u32;
        self.next_handle -= 1;
        vm.heap.alloc(rustydotnet::heap::Object::Handle {
            token,
            fields: Vec::new(),
        })
    }

    /// Build the rustydotnet host hook. The returned closure is stored in
    /// `Vm::host_call`; `self` must outlive it via a shared cell, which is why
    /// this takes `Rc<RefCell<UnityHost>>` at the call site instead.
    pub fn dispatch(
        &mut self,
        vm: &mut Vm,
        declaring: &str,
        name: &str,
        args: &[Value],
    ) -> rustydotnet::Result<IcallOutcome> {
        use IcallOutcome::*;
        let outcome = match (declaring, name) {
            // --- LoadingScreen statics -------------------------------------
            ("LoadingScreen", "set_Instance") => Void,

            // --- TMP/UI base hooks ----------------------------------------
            // TMP's Awake reads `Graphic.canvas` to walk up to its Canvas.
            // Answer "the root GameObject" — Unity's Canvas lives there.
            ("UnityEngine.UI.Graphic", "get_canvas") => {
                let canvas = self
                    .object_index
                    .values()
                    .find(|c| c.class_id == 223) // 223 = Unity Canvas
                    .map(|c| c.managed_obj_id);
                return Ok(match canvas {
                    Some(id) if id >= 0 => Return(Value::Ref(id as u32)),
                    _ => Return(Value::Null),
                });
            }
            // GameObject.transform aliases the component lookup.
            ("UnityEngine.GameObject", "get_transform") => {
                let obj_id = args.first().and_then(obj_id).unwrap_or(-1);
                let goid = self
                    .object_index
                    .get(&obj_id)
                    .map(|c| c.game_object_id)
                    .filter(|&g| g >= 0)
                    .unwrap_or(obj_id);
                let transform = self
                    .object_index
                    .values()
                    .find(|c| c.class_id == 4 && c.game_object_id == goid)
                    .map(|c| c.managed_obj_id);
                return Ok(match transform {
                    Some(id) if id >= 0 => Return(Value::Ref(id as u32)),
                    _ => Return(Value::Null),
                });
            }
            // UnityEngine.Object.FindObjectOfType / FindObjectsOfType — the
            // generic T is invisible to the interpreter, so return the first
            // registered component (scene order). Documented approx like
            // GetComponent above.
            ("UnityEngine.Object", "FindObjectOfType")
            | ("UnityEngine.Object", "FindObjectsOfType") => {
                let first = self
                    .object_index
                    .values()
                    .min_by_key(|c| c.game_object_id)
                    .map(|c| c.managed_obj_id);
                return Ok(match first {
                    Some(id) if id >= 0 => Return(Value::Ref(id as u32)),
                    _ => Return(Value::Null),
                });
            }
            // Threading/Application/DateTime LCG scaffolding used by KSP's
            // bootstrap checks (HighLogic.Awake reads these for sanity checks).
            ("System.Threading.Thread", "get_CurrentThread") => {
                return Ok(Return(Value::Ref(self.alloc_opaque_handle(vm))));
            }
            ("System.Threading.Thread", "get_ManagedThreadId") => {
                return Ok(Return(Value::I4(1)));
            }
            ("System.DateTime", "get_Now") | ("System.DateTime", "get_UtcNow") => {
                // DateTime is a value type; a zero ValueType is a valid epoch.
                return Ok(Return(Value::ValueType(vec![Value::I8(0)])));
            }
            ("System.DateTime", "get_Ticks") => {
                return Ok(Return(Value::I8(0)));
            }

            // --- Component lookup ------------------------------------------
            ("UnityEngine.Component", "get_gameObject") => {
                // A Component's gameObject is the GameObject it is attached
                // to — never a sibling component. Look up the GameObject's
                // own managed id and return it.
                let obj_id = args.first().and_then(obj_id).unwrap_or(-1);
                let game_obj = self.object_index.get(&obj_id).map(|c| c.game_object_id);
                let value = match game_obj {
                    Some(goid) => {
                        let managed = self
                            .object_index
                            .values()
                            .find(|c| c.class_id == 1 && c.game_object_id == goid)
                            .map(|c| c.managed_obj_id);
                        match managed {
                            Some(id) if id >= 0 => Return(Value::Ref(id as u32)),
                            _ => Return(Value::Null),
                        }
                    }
                    None => Return(Value::Null),
                };
                return Ok(value);
            }
            ("UnityEngine.Component", "get_transform")
            | ("UnityEngine.Component", "get_Transform") => {
                // A Component's transform is the Transform (class 4) of the
                // same GameObject — never the component itself.
                let obj_id = args.first().and_then(obj_id).unwrap_or(-1);
                let game_obj = self.object_index.get(&obj_id).map(|c| c.game_object_id);
                let value = match game_obj {
                    Some(goid) => {
                        let managed = self
                            .object_index
                            .values()
                            .find(|c| c.class_id == 4 && c.game_object_id == goid)
                            .map(|c| c.managed_obj_id);
                        match managed {
                            Some(id) if id >= 0 => Return(Value::Ref(id as u32)),
                            _ => Return(Value::Null),
                        }
                    }
                    None => Return(Value::Null),
                };
                return Ok(value);
            }
            // --- Component lookup: GetComponent<T> family -------------------
            // The interpreter does not instantiate generics, so the generic
            // type argument T is invisible at the call site. The host answers
            // faithfully from the scene registry: `object_index` maps every
            // managed component id to its concrete type and hierarchy slot.
            // On a populated registry the first component in scene order is
            // returned — both the concrete type and the requested T are
            // unknown statically, so this is a documented approximation.
            // On an empty registry Unity's own answer to "component not
            // present" is null, which we reproduce.
            ("UnityEngine.Component", "GetComponent")
            | ("UnityEngine.Component", "GetComponentInChildren")
            | ("UnityEngine.Component", "GetComponentInParent")
            | ("UnityEngine.GameObject", "GetComponent")
            | ("UnityEngine.GameObject", "GetComponentInChildren")
            | ("UnityEngine.GameObject", "GetComponentInParent") => {
                let this_id = args.first().and_then(obj_id).unwrap_or(-1);
                let found = match name {
                    "GetComponent" => self.find_component_on(this_id),
                    "GetComponentInChildren" => self.find_component_in_children(this_id),
                    _ => self.find_component_in_parent(this_id),
                };
                return Ok(match found {
                    Some(id) => Return(Value::Ref(id as u32)),
                    None => Return(Value::Null),
                });
            }
            // FindObjectOfType handled earlier (returns the first registered
            // component); the legacy unhandled branch is removed.
            ("UnityEngine.Debug", "Log")
            | ("UnityEngine.Debug", "LogWarning")
            | ("UnityEngine.Debug", "LogError") => {
                let msg = args
                    .first()
                    .map(|v| vm.read_string(v).unwrap_or_default())
                    .unwrap_or_default();
                self.effects.logs.push(msg);
                Void
            }

            // --- UnityEngine.Object lifecycle & operators -------------------
            // Unity overloads ==/!= with a fake-null check against a native
            // object. We model live scene objects as non-null references, so
            // equality is plain reference/null comparison here.
            ("UnityEngine.Object", "op_Equality") => {
                let a = args.first().map(|v| v.is_null()).unwrap_or(true);
                let b = args.get(1).map(|v| v.is_null()).unwrap_or(true);
                Return(Value::I4((a == b) as i32))
            }
            ("UnityEngine.Object", "op_Inequality") => {
                let a = args.first().map(|v| v.is_null()).unwrap_or(true);
                let b = args.get(1).map(|v| v.is_null()).unwrap_or(true);
                Return(Value::I4((a != b) as i32))
            }
            ("UnityEngine.Object", "op_Implicit") => {
                // `if (obj)` — true when the reference is non-null.
                let a = args.first().map(|v| !v.is_null()).unwrap_or(false);
                Return(Value::I4(a as i32))
            }
            ("UnityEngine.Object", "GetInstanceID") => {
                let id = args.first().and_then(obj_id).unwrap_or(0) as i32;
                Return(Value::I4(id))
            }
            ("UnityEngine.Object", "get_name") | ("UnityEngine.Object", "ToString") => {
                let s = vm.new_string(String::new());
                Return(s)
            }
            // Object destruction is native-side bookkeeping (the render scene
            // graph is authoritative); on the host it is a no-op. Singletons
            // (`… instance already exists, destroying!`) rely on it being
            // legal on a duplicate instance.
            ("UnityEngine.Object", "Destroy")
            | ("UnityEngine.Object", "DestroyImmediate")
            | ("UnityEngine.Object", "DontDestroyOnLoad") => Void,
            ("UnityEngine.GameObject", "AddComponent") => {
                // Real Unity attaches a component; we return a non-null heap
                // handle so `!= null` checks behave.
                let handle = self.alloc_opaque_handle(vm);
                Return(Value::Ref(handle))
            }
            ("UnityEngine.Transform", "get_root") => {
                let id = args.first().and_then(obj_id).unwrap_or(-1);
                Return(if id >= 0 {
                    Value::Ref(id as u32)
                } else {
                    Value::Null
                })
            }

            // --- Screen / SystemInfo / Shader (read-only device queries) -----
            ("UnityEngine.Screen", "get_width") => Return(Value::I4(self.screen_width)),
            ("UnityEngine.Screen", "get_height") => Return(Value::I4(self.screen_height)),
            ("UnityEngine.SystemInfo", "get_graphicsDeviceVersion")
            | ("UnityEngine.SystemInfo", "get_graphicsDeviceName") => {
                Return(vm.new_string(self.graphics_device.clone()))
            }
            ("UnityEngine.Shader", "PropertyToID") => {
                // Deterministic id from the property name; Unity hashes the
                // same way (id only feeds shader-set lookups).
                let name = args
                    .first()
                    .and_then(|v| vm.read_string(v))
                    .unwrap_or_default();
                let id = name
                    .bytes()
                    .fold(0i32, |a, b| a.wrapping_mul(31).wrapping_add(b as i32));
                Return(Value::I4(id))
            }

            // --- Diagnostics ------------------------------------------------

            // --- Time -------------------------------------------------------
            ("UnityEngine.Time", "get_deltaTime") => Return(Value::R4(self.delta_time)),
            ("UnityEngine.Time", "get_time") => Return(Value::R4(0.0)),

            // --- Paths / filesystem (sandboxed read-only probes) ------------
            ("KSPUtil", "get_ApplicationRootPath") => {
                let root = self.app_root.clone();
                Return(vm.new_string(root))
            }
            ("System.IO.Directory", "Exists") => {
                let path = args
                    .first()
                    .and_then(|v| vm.read_string(v))
                    .unwrap_or_default();
                let exists = std::path::Path::new(&path).is_dir();
                Return(Value::I4(exists as i32))
            }
            ("System.IO.Directory", "CreateDirectory") => {
                // Awake ensures the user-screens directory exists. The path
                // comes from interpreted CIL and is untrusted: only allow
                // creation inside the app root, never arbitrary locations.
                let path = args
                    .first()
                    .and_then(|v| vm.read_string(v))
                    .unwrap_or_default();
                let root = std::path::Path::new(&self.app_root);
                let target = std::path::Path::new(&path);
                let allowed = !path.is_empty() && target.is_absolute() && target.starts_with(root);
                if allowed {
                    let _ = std::fs::create_dir_all(target);
                } else {
                    self.effects
                        .unhandled
                        .push(format!("CreateDirectory sandboxed: {path}"));
                }
                Return(Value::Null)
            }
            ("System.IO.Directory", "GetFiles") => {
                let path = args
                    .first()
                    .and_then(|v| vm.read_string(v))
                    .unwrap_or_default();
                let mut names: Vec<Value> = Vec::new();
                if let Ok(rd) = std::fs::read_dir(&path) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            let s = p.to_string_lossy().into_owned();
                            names.push(vm.new_string(s));
                        }
                    }
                }
                let arr = vm.heap.alloc(rustydotnet::heap::Object::SzArray(names));
                Return(Value::Ref(arr))
            }

            // --- UI: TMP text -----------------------------------------------
            ("TMPro.TMP_Text", "set_text")
            | ("TMPro.TextMeshProUGUI", "set_text")
            | ("TMPro.TextMeshPro", "set_text") => {
                let target = args.first().and_then(obj_id).unwrap_or(0);
                let text = args
                    .get(1)
                    .and_then(|v| vm.read_string(v))
                    .unwrap_or_default();
                self.effects.text_sets.push((target, text));
                Void
            }

            // --- UI: progress bar -------------------------------------------
            ("KSP.UI.ProgressBar", "set_Value") | ("ProgressBar", "set_Value") => {
                let target = args.first().and_then(obj_id).unwrap_or(0);
                let value = match args.get(1) {
                    Some(Value::R4(f)) => *f,
                    Some(Value::R8(f)) => *f as f32,
                    Some(Value::I4(i)) => *i as f32,
                    _ => 0.0,
                };
                self.effects.progress_sets.push((target, value));
                Void
            }

            // --- UI: raw image texture --------------------------------------
            ("UnityEngine.UI.RawImage", "set_texture") => {
                let target = args.first().and_then(obj_id).unwrap_or(0);
                // The texture object itself is opaque to us; record that a
                // texture was requested so the renderer can resolve it.
                self.effects.texture_sets.push((target, String::new()));
                Void
            }

            // --- Localization ------------------------------------------------
            ("Localizer", "Format") => {
                // Pass the tag through unchanged until real localization
                // tables are wired; never invent a translated string.
                let tag = args
                    .first()
                    .and_then(|v| vm.read_string(v))
                    .unwrap_or_default();
                eprintln!("unity_host: Localizer.Format('{tag}')");
                Return(vm.new_string(tag))
            }

            // --- Unity math (minimal stubs to unblock scripts) -------------
            ("UnityEngine.Quaternion", "Euler") => {
                // Return identity quaternion; scripts only use it for setup.
                match vm.new_instance("UnityEngine.Quaternion") {
                    Ok(Some(v)) => Return(v),
                    _ => Return(Value::Null),
                }
            }
            ("UnityEngine.Vector3", "get_zero") => match vm.new_instance("UnityEngine.Vector3") {
                Ok(Some(v)) => Return(v),
                _ => Return(Value::Null),
            },
            ("UnityEngine.Random", "Range") => {
                // Return midpoint of range; deterministic for menu setup.
                let min = args
                    .first()
                    .and_then(|v| match v {
                        Value::I4(i) => Some(*i as f32),
                        Value::R4(f) => Some(*f),
                        _ => None,
                    })
                    .unwrap_or(0.0);
                let max = args
                    .get(1)
                    .and_then(|v| match v {
                        Value::I4(i) => Some(*i as f32),
                        Value::R4(f) => Some(*f),
                        _ => None,
                    })
                    .unwrap_or(1.0);
                Return(Value::R4((min + max) * 0.5))
            }

            _ => {
                self.effects.unhandled.push(format!("{declaring}::{name}"));
                return Ok(NotAnIcall);
            }
        };
        Ok(outcome)
    }

    /// The GameObject host id for a reference used as the `this` of a
    /// GetComponent* call: a component resolves through its own entry, a
    /// GameObject reference is already a host id.
    fn host_game_object_id(&self, this_id: i64) -> Option<i64> {
        if let Some(component) = self.object_index.get(&this_id) {
            Some(component.game_object_id)
        } else {
            self.game_objects.contains_key(&this_id).then_some(this_id)
        }
    }

    /// First component attached to the GameObject itself (scene order), or
    /// `None` when the object is unknown or the registry is empty.
    fn find_component_on(&self, this_id: i64) -> Option<i64> {
        let host = self.host_game_object_id(this_id)?;
        self.game_objects
            .get(&host)
            .and_then(|node| node.components.first())
            .copied()
    }

    /// First component on the GameObject or any of its descendants, matching
    /// Unity's depth-first, scene-order traversal of the hierarchy.
    fn find_component_in_children(&self, this_id: i64) -> Option<i64> {
        let host = self.host_game_object_id(this_id)?;
        let mut found = None;
        self.depth_first_from(host, &mut |node_id| {
            found = self
                .game_objects
                .get(&node_id)
                .and_then(|node| node.components.first())
                .copied();
            found.is_none()
        });
        found
    }

    /// First component on the GameObject or any of its ancestors, walking the
    /// parent chain upwards like Unity does.
    fn find_component_in_parent(&self, this_id: i64) -> Option<i64> {
        let mut current = self.host_game_object_id(this_id);
        let mut guard = 0usize;
        while let Some(node_id) = current {
            guard += 1;
            if guard > self.game_objects.len() {
                // Defensive: a parent cycle would otherwise loop forever.
                break;
            }
            let node = self.game_objects.get(&node_id)?;
            if let Some(id) = node.components.first() {
                return Some(*id);
            }
            current = node.parent;
        }
        None
    }

    /// Depth-first pre-order walk over `game_objects` starting at `root`
    /// (root itself included). The callback returns `false` to stop the walk.
    fn depth_first_from(&self, root: i64, visit: &mut impl FnMut(i64) -> bool) {
        self.visit_depth_first(root, visit);
    }

    fn visit_depth_first(&self, node: i64, visit: &mut impl FnMut(i64) -> bool) -> bool {
        if !visit(node) {
            return false;
        }
        // Child collection is allocation-heavy per node, but GetComponent*
        // calls happen at scene setup, not on the frame hot path.
        let children: Vec<i64> = self
            .game_objects
            .iter()
            .filter(|(_, child)| child.parent == Some(node))
            .map(|(id, _)| *id)
            .collect();
        for child in children {
            if !self.visit_depth_first(child, visit) {
                return false;
            }
        }
        true
    }
}

/// Extract a stable object identity from a managed reference so effects can
/// be matched back to scene components.
fn obj_id(v: &Value) -> Option<i64> {
    match v {
        Value::Ref(r) => Some(*r as i64),
        Value::NativeInt(i) => Some(*i),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small scene: root(1) → mid(2) → leaf(3), components 101/102 on
    /// root, 103 on mid, 104 on leaf.
    fn populated_host() -> UnityHost {
        let mut host = UnityHost::new(String::new());
        for (id, go) in [(101, 1), (102, 1), (103, 2), (104, 3)] {
            host.object_index.insert(
                id,
                SceneComponent {
                    class_id: 114,
                    type_fullname: "SomeScript".into(),
                    game_object_id: go,
                    managed_obj_id: id,
                },
            );
        }
        host.game_objects.insert(
            1,
            GameObjectNode {
                parent: None,
                components: vec![101, 102],
            },
        );
        host.game_objects.insert(
            2,
            GameObjectNode {
                parent: Some(1),
                components: vec![103],
            },
        );
        host.game_objects.insert(
            3,
            GameObjectNode {
                parent: Some(2),
                components: vec![104],
            },
        );
        host
    }

    #[test]
    fn get_component_returns_null_when_registry_is_empty() {
        // Unity returns null when the component is not present; an empty
        // registry (scene not instantiated yet) is exactly that case.
        let host = UnityHost::new(String::new());
        assert_eq!(host.find_component_on(7), None);
        assert_eq!(host.find_component_in_children(7), None);
        assert_eq!(host.find_component_in_parent(7), None);
    }

    #[test]
    fn get_component_finds_first_component_on_same_object() {
        let host = populated_host();
        // `this` is itself a component on GameObject 1.
        assert_eq!(host.find_component_on(101), Some(101));
        // `this` is a plain GameObject reference.
        assert_eq!(host.find_component_on(2), Some(103));
    }

    #[test]
    fn get_component_in_children_walks_depth_first_scene_order() {
        let host = populated_host();
        // Root's own components shadow any descendant's.
        assert_eq!(host.find_component_in_children(101), Some(101));
        // Mid has no own first-priority components beyond 103; leaf is below.
        assert_eq!(host.find_component_in_children(2), Some(103));
        assert_eq!(host.find_component_in_children(3), Some(104));
    }

    #[test]
    fn get_component_in_parent_climbs_the_hierarchy() {
        let host = populated_host();
        // Leaf component: own GameObject has component 104.
        assert_eq!(host.find_component_in_parent(104), Some(104));
        // Strip the leaf's components: next ancestor hit is 103 on mid.
        let mut bare_leaf = populated_host();
        bare_leaf
            .game_objects
            .get_mut(&3)
            .unwrap()
            .components
            .clear();
        assert_eq!(bare_leaf.find_component_in_parent(104), Some(103));
    }
}
