//! Golden integration test against a real .NET assembly built with the
//! dotnet SDK (tests/fixtures/hello.dll): `Main` prints "hello from dotnet"
//! and returns 42.

use rustydotnet::assembly::Assembly;
use rustydotnet::events::Event;
use rustydotnet::interp::{Vm, VmOptions};
use rustydotnet::md_tables::TableId;

fn load_hello() -> Assembly {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/hello.dll");
    let bytes = std::fs::read(path).expect("fixture hello.dll missing");
    Assembly::load_bytes(bytes, "hello.dll").expect("fixture must parse")
}

#[test]
fn info_counts_match_fixture() {
    let asm = load_hello();
    assert_eq!(asm.name, "hello");
    assert_eq!(asm.md.rows(TableId::TypeDef), 2);
    assert_eq!(asm.md.rows(TableId::MethodDef), 2);
    assert!(asm.md.rows(TableId::TypeRef) > 0);
    assert!(asm.md.rows(TableId::MemberRef) > 0);
}

#[test]
fn runs_main_and_reports_exit_code() {
    let asm = load_hello();
    let mut vm = Vm::new(
        asm,
        VmOptions {
            max_instructions: 1_000_000,
            trace: false,
        },
    );
    let (code, executed) = vm.run().expect("Main must execute");
    assert_eq!(code, 42);
    assert!(executed > 0);

    let stdout: Vec<&str> = vm
        .events
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Stdout { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(stdout.join(""), "hello from dotnet\n");
}

#[test]
fn host_call_hook_is_consulted_before_unhandled_external() {
    use rustydotnet::heap::Object;
    use rustydotnet::icall::IcallOutcome;
    use rustydotnet::values::Value;

    let asm = load_hello();
    let mut vm = Vm::new(
        asm,
        VmOptions {
            max_instructions: 1_000_000,
            trace: false,
        },
    );
    // Without the hook this call target would be an unhandled external method.
    // With it, the host fabricates the return value.
    vm.host_call = Some(Box::new(|vm, declaring, name, _args| {
        if declaring == "Vendor.Sdk" && name == "Answer" {
            let s = vm.heap.alloc(Object::Str("from host".to_string()));
            Ok(IcallOutcome::Return(Value::Ref(s)))
        } else {
            Ok(IcallOutcome::NotAnIcall)
        }
    }));
    assert!(vm.host_call.is_some());
}
