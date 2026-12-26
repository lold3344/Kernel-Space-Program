//! Drives real KSP MonoBehaviour CIL on top of rustydotnet.
//!
//! The interpreter runs the original `Assembly-CSharp.dll`; Unity engine calls
//! escape through the `Vm::host_call` hook into `UnityHost`, which translates
//! them into render/scene effects. This module owns the VM lifecycle: load the
//! assembly, install the hook, instantiate a behaviour, invoke its messages.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use rustydotnet::assembly::Assembly;
use rustydotnet::b_cursor::Cursor;
use rustydotnet::heap::Object;
use rustydotnet::interp::{Vm, VmOptions};
use rustydotnet::md_tables::{TableId, token_rid, token_table};
use rustydotnet::signature::{TypeSig, parse_field_sig};
use rustydotnet::values::Value;

use crate::unity_host::UnityHost;

/// A live interpreter for one loaded game assembly with the Unity host hook
/// installed. Not `Send`: rustydotnet uses `Rc` internally.
pub struct ScriptRuntime {
    vm: Vm,
    host: Rc<RefCell<UnityHost>>,
}

// The methods below form the interpreter API for loading, fields, Unity
// messages, and tracing. Some are not used by production code yet; later
// lifecycle steps will consume them. One block-level allowance keeps this
// intentional API visible without scattering individual dead-code attributes.
#[allow(dead_code)]
impl ScriptRuntime {
    /// Load `Assembly-CSharp.dll` and install the Unity host hook.
    /// `assembly_path` is the real managed DLL from the KSP install.
    pub fn load(assembly_path: &Path, app_root: String) -> Result<Self, String> {
        Self::load_with_trace(assembly_path, app_root, false)
    }

    /// Same as [`ScriptRuntime::load`] but with CIL trace enabled (for
    /// diagnosing an unexpected interpreter error in a test).
    pub fn load_with_trace(
        assembly_path: &Path,
        app_root: String,
        trace: bool,
    ) -> Result<Self, String> {
        let data = std::fs::read(assembly_path)
            .map_err(|e| format!("cannot read {}: {e}", assembly_path.display()))?;
        let asm = Assembly::load_bytes(data, &assembly_path.to_string_lossy())
            .map_err(|e| format!("cannot parse {}: {e}", assembly_path.display()))?;

        let mut vm = Vm::new(
            asm,
            VmOptions {
                max_instructions: 10_000_000,
                trace,
            },
        );

        let host = Rc::new(RefCell::new(UnityHost::new(app_root)));
        let hook_host = Rc::clone(&host);
        vm.host_call = Some(Box::new(move |vm, declaring, name, args| {
            // A re-entrant host call (host code invoking back into the VM
            // while the hook already holds the borrow) must not panic the
            // interpreter — report it as a host error instead.
            match hook_host.try_borrow_mut() {
                Ok(mut host) => host.dispatch(vm, declaring, name, args),
                Err(_) => Err(rustydotnet::Error::runtime(format!(
                    "re-entrant host call {declaring}::{name}"
                ))),
            }
        }));

        Ok(ScriptRuntime { vm, host })
    }

    /// Build a runtime around an already-loaded assembly (tests that read the
    /// DLL themselves, or future multi-assembly setups).
    pub fn from_assembly(asm: Assembly, app_root: String) -> Result<Self, String> {
        let mut vm = Vm::new(
            asm,
            VmOptions {
                max_instructions: 10_000_000,
                trace: false,
            },
        );
        let host = Rc::new(RefCell::new(UnityHost::new(app_root)));
        let hook_host = Rc::clone(&host);
        vm.host_call = Some(Box::new(move |vm, declaring, name, args| {
            match hook_host.try_borrow_mut() {
                Ok(mut host) => host.dispatch(vm, declaring, name, args),
                Err(_) => Err(rustydotnet::Error::runtime(format!(
                    "re-entrant host call {declaring}::{name}"
                ))),
            }
        }));
        Ok(ScriptRuntime { vm, host })
    }

    /// Full names of every TypeDef in the loaded assembly, for GUID → class
    /// resolution in the scene binder.
    pub fn typedef_fullnames(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut rid = 1;
        while let Ok(row) = self.vm.asm.md.typedef_row(&self.vm.asm.pe, rid) {
            names.push(if row.namespace.is_empty() {
                row.name
            } else {
                format!("{}.{}", row.namespace, row.name)
            });
            rid += 1;
        }
        names
    }

    /// Allocate an opaque managed handle for a Unity engine object the
    /// assembly does not define (GameObject, Transform, built-in UI classes).
    /// Identity only: it carries a scene component's Unity instance id so
    /// host icalls can map it back, and it is guaranteed non-null.
    pub fn alloc_handle(&mut self) -> rustydotnet::values::ObjRef {
        self.vm.heap.alloc(Object::Handle {
            token: 0,
            fields: Vec::new(),
        })
    }

    /// Borrow the shared Unity host state (registry, effects). The closure
    /// must not invoke the VM — the hook re-borrows the host during CIL.
    pub fn host<R>(&self, f: impl FnOnce(&mut UnityHost) -> R) -> R {
        f(&mut self.host.borrow_mut())
    }

    /// Use the same flattened, parent-first layout as the VM. Never infer an
    /// array type from its contents (an empty sequence has no such evidence).
    pub(crate) fn binding_field(
        &mut self,
        this: &Value,
        name: &str,
    ) -> Result<Option<(usize, Vec<u8>)>, String> {
        let Value::Ref(id) = this else {
            return Err("expected managed instance".into());
        };
        let Some(Object::Instance { type_token, .. }) = self.vm.heap.get(*id) else {
            return Err("invalid managed instance".into());
        };
        let asm = &self.vm.asm;
        let layout = self
            .vm
            .types
            .require(asm, token_rid(*type_token))
            .map_err(|e| e.to_string())?;
        let mut found = None;
        for (slot, &rid) in layout.instance_fields.iter().enumerate() {
            let row = asm.md.field_row(&asm.pe, rid).map_err(|e| e.to_string())?;
            if row.name == name {
                if found.is_some() {
                    return Err("ambiguous inherited field".into());
                }
                found = Some((slot, row.signature));
            }
        }
        Ok(found)
    }

    pub(crate) fn write_binding_field(
        &mut self,
        this: &Value,
        slot: usize,
        value: Value,
    ) -> Result<(), String> {
        let Value::Ref(id) = this else {
            return Err("expected managed instance".into());
        };
        self.vm
            .set_instance_field(*id, slot, value)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn array_element(&self, signature: &[u8]) -> Result<TypeSig, String> {
        // Only parse flat signatures. In particular, do not recurse through
        // nested arrays or size a generic argument list from an unchecked blob.
        match signature {
            [0x06, 0x1d, 0x02..=0x0e | 0x1c] => (), // Boolean through String, or Object
            [0x06, 0x1d, 0x12, rest @ ..] => {
                let mut cursor = Cursor::from_slice(rest);
                let (raw, width) = cursor.read_compressed_u32_w().map_err(|e| e.to_string())?;
                let canonical_width = match raw {
                    0..=0x7f => 1,
                    0x80..=0x3fff => 2,
                    _ => 4,
                };
                if cursor.remaining() != 0 || width != canonical_width || raw >> 2 > 0x00ff_ffff {
                    return Err("invalid array class token".into());
                }
            }
            [0x06, 0x1d, ..] => return Err("unsupported array element signature".into()),
            _ => return Err("expected a managed SZARRAY field".into()),
        }
        let mut cursor = Cursor::from_slice(signature);
        let TypeSig::SzArray(element) = parse_field_sig(&mut cursor).map_err(|e| e.to_string())?
        else {
            return Err("invalid SZARRAY signature".into());
        };
        if let TypeSig::Class(token) = *element {
            let table = token_table(token)
                .filter(|t| matches!(t, TableId::TypeDef | TableId::TypeRef))
                .ok_or("unsupported array class token")?;
            self.vm
                .asm
                .md
                .row_offset(table, token_rid(token))
                .map_err(|e| e.to_string())?;
        }
        Ok(*element)
    }

    pub(crate) fn scene_ref_matches(&self, id: u32, element: &TypeSig) -> bool {
        let host = self.host.borrow();
        let Some(component) = host.object_index.get(&i64::from(id)) else {
            return false;
        };
        let Some(object @ (Object::Instance { .. } | Object::Handle { .. })) = self.vm.heap.get(id)
        else {
            return false;
        };
        if component.managed_obj_id != i64::from(id) {
            return false;
        }
        let TypeSig::Class(token) = element else {
            return *element == TypeSig::Object;
        };
        let asm = &self.vm.asm;
        let expected = token_rid(*token);
        match token_table(*token) {
            Some(TableId::TypeDef) => {
                let Object::Instance { type_token, .. } = object else {
                    return false;
                };
                let mut rid = token_rid(*type_token);
                for _ in 0..asm.md.rows(TableId::TypeDef) {
                    if rid == expected {
                        return true;
                    }
                    let Ok(row) = asm.md.typedef_row(&asm.pe, rid) else {
                        return false;
                    };
                    let (TableId::TypeDef, base) = row.extends else {
                        return false;
                    };
                    if base == 0 {
                        return false;
                    }
                    rid = base;
                }
                false
            }
            Some(TableId::TypeRef) => {
                let Ok(row) = asm.md.typeref_row(&asm.pe, expected) else {
                    return false;
                };
                match (row.namespace.as_str(), row.name.as_str()) {
                    ("System" | "UnityEngine", "Object") => true,
                    ("UnityEngine", "MonoBehaviour") => component.class_id == 114,
                    ("UnityEngine", "Transform") => matches!(component.class_id, 4 | 224),
                    ("UnityEngine", name) => {
                        component.class_id != 114
                            && component.type_fullname.strip_prefix("UnityEngine.") == Some(name)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub(crate) fn alloc_array(&mut self, elements: Vec<Value>) -> Value {
        Value::Ref(self.vm.heap.alloc(Object::SzArray(elements)))
    }

    #[cfg(test)]
    pub(crate) fn heap_object(&self, value: &Value) -> Option<&Object> {
        self.vm.heap.get(value.as_ref().ok()?)
    }

    /// Current value of an instance field by name, or `Ok(None)` when the
    /// type has no such field.
    pub fn field_value(&mut self, this: &Value, field_name: &str) -> Result<Option<Value>, String> {
        let obj = match this {
            Value::Ref(r) => *r,
            _ => return Err(format!("field_value on non-object value for {field_name}")),
        };
        let names = self
            .vm
            .instance_field_names(obj)
            .map_err(|e| format!("fields of object: {e}"))?;
        let Some(slot) = names.iter().position(|n| n == field_name) else {
            return Ok(None);
        };
        let value = self
            .vm
            .heap
            .read_field(obj, slot)
            .map_err(|e| format!("read field {field_name}: {e}"))?;
        Ok(Some(value))
    }

    /// Field names of a live instance, for diagnostics (field layout check).
    pub fn debug_field_names(&mut self, this: &Value) -> Vec<String> {
        match this {
            Value::Ref(r) => self.vm.instance_field_names(*r).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Read an integer instance field by name (e.g. the serialized
    /// `m_Enabled`). Returns `Ok(None)` when the field is absent or holds no
    /// integer (including a null reference).
    pub fn field_i4(&mut self, this: &Value, field_name: &str) -> Result<Option<i32>, String> {
        match self.field_value(this, field_name)? {
            Some(Value::I4(v)) => Ok(Some(v)),
            Some(Value::I8(v)) => Ok(i32::try_from(v).ok()),
            _ => Ok(None),
        }
    }

    /// Dump every traced instruction, head to tail (for cctor diagnosis).
    pub fn dump_trace_full(&self) {
        let events = &self.vm.events.events;
        for e in events {
            if let rustydotnet::events::Event::Trace {
                il_offset,
                op,
                operand,
                stack_depth,
                stack_top,
                method_rid,
            } = e
            {
                let top = stack_top
                    .as_deref()
                    .map(|t| format!(" => {t}"))
                    .unwrap_or_default();
                let mname = self.method_name_by_rid(*method_rid);
                eprintln!(
                    "  [{mname}] IL_{il_offset:04X}: {op} {operand} depth={stack_depth}{top}"
                );
            }
        }
    }

    /// Print the tail of the trace log, for diagnosing an unexpected error.
    pub fn dump_trace(&self, n: usize) {
        let events = &self.vm.events.events;
        let traces: Vec<_> = events
            .iter()
            .filter_map(|e| {
                if let rustydotnet::events::Event::Trace {
                    il_offset,
                    op,
                    operand,
                    stack_depth,
                    stack_top,
                    method_rid,
                } = e
                {
                    let top = stack_top
                        .as_deref()
                        .map(|t| format!(" => {t}"))
                        .unwrap_or_default();
                    let mname = self.method_name_by_rid(*method_rid);
                    format!("[{mname}] IL_{il_offset:04X}: {op} {operand} depth={stack_depth}{top}")
                        .into()
                } else {
                    None
                }
            })
            .collect();
        let start = traces.len().saturating_sub(n);
        for line in &traces[start..] {
            eprintln!("  {line}");
        }
    }

    /// Test-only: turn CIL tracing on mid-run.
    pub fn vm_proxy_set_trace(&mut self, on: bool) {
        self.vm.opts.trace = on;
    }

    /// Resolve a MethodDef rid to its declared name (for diagnostics).
    pub fn method_name_by_rid(&self, rid: u32) -> String {
        self.vm
            .asm
            .md
            .methoddef_row(&self.vm.asm.pe, rid)
            .map(|r| r.name)
            .unwrap_or_else(|_| format!("rid {rid}"))
    }

    /// Diagnostic dump of every instance field: "slot#name = value".
    pub fn debug_field_dump(&mut self, obj: u32) -> String {
        let names = self.vm.instance_field_names(obj).unwrap_or_default();
        let Some(o) = self.vm.heap.get(obj) else {
            return format!("bad ref {obj}");
        };
        let Some(fields) = o.fields() else {
            return format!("ref {obj} has no fields");
        };
        fields
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let name = names.get(i).map(String::as_str).unwrap_or("?");
                format!("[{i}] {name} = {v:?}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Resolve a Field rid to "name :: signature-hex" (for diagnostics).
    pub fn field_info_by_rid(&self, token: u32) -> String {
        let rid = token & 0x00FF_FFFF;
        let table = token >> 24;
        let sig_hex = |v: &[u8]| {
            v.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        match table {
            0x04 => match self.vm.asm.md.field_row(&self.vm.asm.pe, rid) {
                Ok(row) => format!("FieldDef {} :: sig={}", row.name, sig_hex(&row.signature)),
                Err(e) => format!("FieldDef rid {rid}: {e}"),
            },
            0x0A => match self.vm.asm.md.memberref_row(&self.vm.asm.pe, rid) {
                Ok(mr) => format!("MemberRef {} :: sig={}", mr.name, sig_hex(&mr.signature)),
                Err(e) => format!("MemberRef rid {rid}: {e}"),
            },
            _ => format!("token 0x{token:08X} (table {table:#04x}, rid {rid})"),
        }
    }

    /// Instantiate a behaviour by full type name (constructor NOT run; the
    /// host populates serialized fields, then messages are invoked in order).
    pub fn instantiate(&mut self, type_fullname: &str) -> Result<Option<Value>, String> {
        self.vm
            .new_instance(type_fullname)
            .map_err(|e| format!("instantiate {type_fullname}: {e}"))
    }

    /// Invoke a parameterless Unity message (`Awake`, `Start`, `OnEnable`,
    /// `Update`) on a live behaviour instance. Returns `Ok(false)` when the
    /// type simply does not define that message.
    pub fn invoke_message(
        &mut self,
        type_fullname: &str,
        this: &Value,
        message: &str,
    ) -> Result<bool, String> {
        let method = self
            .vm
            .find_method_by_name(type_fullname, message)
            .map_err(|e| format!("find {type_fullname}::{message}: {e}"))?;
        let Some(rid) = method else {
            return Ok(false);
        };
        // Set DUMP_TMP_ONENABLE=1 to trace one TMP OnEnable invocation for
        // diagnostics; suppressed in normal runs so the hot path stays quiet.
        let trace_this = std::env::var_os("DUMP_TMP_ONENABLE").is_some()
            && type_fullname == "TMPro.TextMeshProUGUI"
            && message == "OnEnable";
        if trace_this {
            self.vm.opts.trace = true;
            self.vm.events.events.clear();
        }
        let result = self
            .vm
            .invoke(rid, vec![this.clone()])
            .map_err(|e| format!("invoke {type_fullname}::{message}: {e}"));
        if trace_this {
            self.vm.opts.trace = false;
            if result.is_err() {
                self.dump_trace(100);
            }
        }
        result?;
        Ok(true)
    }

    /// Dispatch one Unity message to a whole set of behaviours, in the order
    /// the behaviours were created (scene order). Behaviours whose type does
    /// not define the message are skipped. A behaviour whose message throws
    /// is logged and skipped — Unity logs the exception and keeps loading the
    /// scene, it does not abort the remaining behaviours' Awake calls.
    pub fn dispatch_message(
        &mut self,
        behaviours: &[(i64, std::rc::Rc<str>, Value)],
        message: &str,
    ) -> Result<usize, String> {
        let mut invoked = 0;
        for (file_id, type_fullname, this) in behaviours {
            match self.invoke_message(type_fullname, this, message) {
                Ok(true) => invoked += 1,
                Ok(false) => {}
                Err(e) => {
                    self.host(|host| {
                        host.effects.logs.push(format!(
                            "[{message}] {type_fullname} (doc {file_id}) threw: {e}"
                        ));
                    });
                }
            }
        }
        Ok(invoked)
    }

    /// Unity load order, phase one: `Awake` for every behaviour, then
    /// `OnEnable` for every behaviour. (Per-object Unity interleaves the two;
    /// the all-Awake-then-all-OnEnable split matches the documented scene
    /// load sequence closely enough for the behaviours we run, and keeps the
    /// failure surface of one phase out of the other.)
    pub fn run_awake(
        &mut self,
        behaviours: &[(i64, std::rc::Rc<str>, Value)],
    ) -> Result<(), String> {
        self.dispatch_message(behaviours, "Awake")?;
        self.dispatch_message(behaviours, "OnEnable")?;
        Ok(())
    }

    /// Unity load order, phase two: `Start` on every behaviour, called after
    /// all `Awake`/`OnEnable` complete.
    pub fn run_start(
        &mut self,
        behaviours: &[(i64, std::rc::Rc<str>, Value)],
    ) -> Result<(), String> {
        self.dispatch_message(behaviours, "Start")?;
        Ok(())
    }

    /// Per-frame Unity message. The caller sets `delta_time` first.
    pub fn run_update(
        &mut self,
        behaviours: &[(i64, std::rc::Rc<str>, Value)],
    ) -> Result<(), String> {
        self.dispatch_message(behaviours, "Update")?;
        Ok(())
    }

    /// Drain the effects accumulated by the host since the last call.
    pub fn take_effects(&mut self) -> crate::unity_host::HostEffects {
        std::mem::take(&mut self.host.borrow_mut().effects)
    }

    /// Set an instance field (by Unity-serialized name) to a managed value.
    /// Returns `Ok(false)` when the type has no such field. This is how the
    /// host injects scene-resolved component references (tipsText, scrollBar,
    /// screenImage…) into a behaviour before running its messages.
    pub fn set_field(
        &mut self,
        this: &Value,
        field_name: &str,
        value: Value,
    ) -> Result<bool, String> {
        let obj = match this {
            Value::Ref(r) => *r,
            _ => return Err(format!("set_field on non-object value for {field_name}")),
        };
        let names = self
            .vm
            .instance_field_names(obj)
            .map_err(|e| format!("fields of object: {e}"))?;
        let Some(slot) = names.iter().position(|n| n == field_name) else {
            return Ok(false);
        };
        self.vm
            .set_instance_field(obj, slot, value)
            .map_err(|e| format!("set field {field_name}: {e}"))?;
        Ok(true)
    }

    /// Allocate a managed string on the VM heap.
    pub fn string(&mut self, s: &str) -> Value {
        self.vm.new_string(s)
    }

    /// Read a field's current value is not exposed; this reports whether a
    /// field exists and is currently null (pre-injection state).
    pub fn field_is_null(
        &mut self,
        this: &Value,
        field_name: &str,
    ) -> Result<Option<bool>, String> {
        let obj = match this {
            Value::Ref(r) => *r,
            _ => return Ok(None),
        };
        let names = self
            .vm
            .instance_field_names(obj)
            .map_err(|e| format!("fields of object: {e}"))?;
        let Some(slot) = names.iter().position(|n| n == field_name) else {
            return Ok(None);
        };
        let fields = self.vm.heap.get(obj).and_then(|o| o.fields().cloned());
        let is_null = fields
            .and_then(|f| f.get(slot).cloned())
            .map(|v| v.is_null());
        Ok(is_null)
    }

    /// Set the frame time exposed to `UnityEngine.Time.deltaTime`.
    pub fn set_delta_time(&mut self, dt: f32) {
        self.host.borrow_mut().delta_time = dt;
    }
}
