//! Drives real KSP MonoBehaviour CIL on top of rustydotnet.
//!
//! The interpreter runs the original `Assembly-CSharp.dll`; Unity engine calls
//! escape through the `Vm::host_call` hook into `UnityHost`, which translates
//! them into render/scene effects. This module owns the VM lifecycle: load the
//! assembly, install the hook, instantiate a behaviour, invoke its messages.

#[allow(dead_code)] // wired into the real scene-host in the next step
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use rustydotnet::assembly::Assembly;
use rustydotnet::interp::{Vm, VmOptions};
use rustydotnet::values::Value;

use crate::unity_host::UnityHost;

/// A live interpreter for one loaded game assembly with the Unity host hook
/// installed. Not `Send`: rustydotnet uses `Rc` internally.
pub struct ScriptRuntime {
    vm: Vm,
    host: Rc<RefCell<UnityHost>>,
}

impl ScriptRuntime {
    /// Load `Assembly-CSharp.dll` and install the Unity host hook.
    /// `assembly_path` is the real managed DLL from the KSP install.
    #[allow(dead_code)] // wired into the real scene-host in the next step
    pub fn load(assembly_path: &Path, app_root: String) -> Result<Self, String> {
        Self::load_with_trace(assembly_path, app_root, false)
    }

    /// Same as [`ScriptRuntime::load`] but with CIL trace enabled (for
    /// diagnosing an unexpected interpreter error in a test).
    #[allow(dead_code)] // wired into the real scene-host in the next step
    pub fn load_with_trace(assembly_path: &Path, app_root: String, trace: bool) -> Result<Self, String> {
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
            hook_host.borrow_mut().dispatch(vm, declaring, name, args)
        }));

        Ok(ScriptRuntime { vm, host })
    }

    /// Print the tail of the trace log, for diagnosing an unexpected error.
    #[allow(dead_code)] // wired into the real scene-host in the next step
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
                } = e
                {
                    Some(format!("IL_{il_offset:04X}: {op} {operand} depth={stack_depth}"))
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
    #[allow(dead_code)] // wired into the real scene-host in the next step
    pub fn vm_proxy_set_trace(&mut self, on: bool) {
        self.vm.opts.trace = on;
    }

    /// Instantiate a behaviour by full type name (constructor NOT run; the
    /// host populates serialized fields, then messages are invoked in order).
    #[allow(dead_code)] // wired into the real scene-host in the next step
    pub fn instantiate(&mut self, type_fullname: &str) -> Result<Option<Value>, String> {
        self.vm
            .new_instance(type_fullname)
            .map_err(|e| format!("instantiate {type_fullname}: {e}"))
    }

    /// Invoke a parameterless Unity message (`Awake`, `Start`, `OnEnable`,
    /// `Update`) on a live behaviour instance. Returns `Ok(false)` when the
    /// type simply does not define that message.
    #[allow(dead_code)] // wired into the real scene-host in the next step
    pub fn invoke_message(&mut self, type_fullname: &str, this: &Value, message: &str) -> Result<bool, String> {
        let method = self
            .vm
            .find_method_by_name(type_fullname, message)
            .map_err(|e| format!("find {type_fullname}::{message}: {e}"))?;
        let Some(rid) = method else {
            return Ok(false);
        };
        self.vm
            .invoke(rid, vec![this.clone()])
            .map_err(|e| format!("invoke {type_fullname}::{message}: {e}"))?;
        Ok(true)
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
    #[allow(dead_code)] // used by the next step (string injection)
    pub fn string(&mut self, s: &str) -> Value {
        self.vm.new_string(s)
    }

    /// Read a field's current value is not exposed; this reports whether a
    /// field exists and is currently null (pre-injection state).
    pub fn field_is_null(&mut self, this: &Value, field_name: &str) -> Result<Option<bool>, String> {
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
    #[allow(dead_code)] // used by the next step (game-loop timing)
    pub fn set_delta_time(&mut self, dt: f32) {
        self.host.borrow_mut().delta_time = dt;
    }
}
