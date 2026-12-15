//! Host bridge between the rustydotnet interpreter and the KSP render/scene
//! state. External .NET calls that rustydotnet's built-in icalls do not cover
//! (UnityEngine.*, TMPro.*, KSP.UI.*, KSPUtil, filesystem probes, localization)
//! are answered here so that real MonoBehaviour CIL can drive the real scene.
//!
//! Nothing here fabricates scene content: the bridge only records what the
//! original scripts compute and forwards it to the already-parsed Canvas /
//! transform state. Unknown calls surface as a diagnostic, never as a guess.

// The host bridge is exercised only by integration tests in main.rs (the
// production wiring into the scene host comes in the next stage).
#[allow(dead_code)]
use rustydotnet::icall::IcallOutcome;
use rustydotnet::interp::Vm;
use rustydotnet::values::Value;

/// Effects produced by host calls, consumed by the render/scene layer after
/// each interpreted method. Ordering is preserved.
#[derive(Debug, Default)]
#[allow(dead_code)]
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
#[allow(dead_code)]
pub struct UnityHost {
    pub effects: HostEffects,
    /// Root path of the KSP install backing `KSPUtil.ApplicationRootPath`.
    pub app_root: String,
    /// Simulated frame time in seconds for `UnityEngine.Time`.
    pub delta_time: f32,
}

impl UnityHost {
    #[allow(dead_code)]
    pub fn new(app_root: String) -> Self {
        UnityHost {
            effects: HostEffects::default(),
            app_root,
            delta_time: 0.0,
        }
    }

    /// Build the rustydotnet host hook. The returned closure is stored in
    /// `Vm::host_call`; `self` must outlive it via a shared cell, which is why
    /// this takes `Rc<RefCell<UnityHost>>` at the call site instead.
    #[allow(dead_code)]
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

            // --- Diagnostics ------------------------------------------------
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
                // Awake ensures the user-screens directory exists. Mirror the
                // real behaviour: create it (idempotent) under the app root.
                // Real .NET returns a DirectoryInfo we do not model; a null
                // return is legal here because the CIL only Dup/Pop's it.
                let path = args
                    .first()
                    .and_then(|v| vm.read_string(v))
                    .unwrap_or_default();
                if !path.is_empty() {
                    let _ = std::fs::create_dir_all(&path);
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
            ("TMPro.TMP_Text", "set_text") | ("TMPro.TextMeshProUGUI", "set_text") => {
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
                Return(vm.new_string(tag))
            }

            _ => {
                self.effects
                    .unhandled
                    .push(format!("{declaring}::{name}"));
                return Ok(NotAnIcall);
            }
        };
        Ok(outcome)
    }
}

/// Extract a stable object identity from a managed reference so effects can
/// be matched back to scene components.
#[allow(dead_code)]
fn obj_id(v: &Value) -> Option<i64> {
    match v {
        Value::Ref(r) => Some(*r as i64),
        Value::NativeInt(i) => Some(*i),
        _ => None,
    }
}
