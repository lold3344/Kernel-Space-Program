use rustydotnet::Error;
use rustydotnet::assembly::Assembly;
use rustydotnet::heap::Object;
use rustydotnet::icall::{IcallOutcome, try_invoke};
use rustydotnet::il::Op;
use rustydotnet::interp::{Vm, VmOptions};
use rustydotnet::md_tables::{TableId, make_token};
use rustydotnet::values::{NULL_REF, Value};

const DIMENSION_METHODS: [&str; 3] = ["GetLength", "GetLowerBound", "GetUpperBound"];

// A single static method: ldarg.0; [ldarg.1;] callvirt MemberRef(1); ret.
// Keep the entire test image in the identity-mapped PE header range.
fn caller(method: &str) -> Vm {
    const CLI: usize = 0x140;
    const BODY: usize = 0x190;
    const MD: usize = 0x200;
    let mut image = vec![0u8; 0x400];
    image[..2].copy_from_slice(b"MZ");
    image[0x3c] = 0x40;
    image[0x40..0x44].copy_from_slice(b"PE\0\0");
    image[0x54..0x56].copy_from_slice(&224u16.to_le_bytes());
    let opt = &mut image[0x58..];
    opt[..2].copy_from_slice(&0x10bu16.to_le_bytes());
    opt[60..64].copy_from_slice(&0x400u32.to_le_bytes());
    opt[92] = 16;
    opt[208..212].copy_from_slice(&(CLI as u32).to_le_bytes());
    opt[212] = 72;
    image[CLI] = 72;
    image[CLI + 8..CLI + 12].copy_from_slice(&(MD as u32).to_le_bytes());
    image[CLI + 12..CLI + 16].copy_from_slice(&0x200u32.to_le_bytes());

    let dimension = DIMENSION_METHODS.contains(&method);
    let mut code = vec![Op::Ldarg0 as u8];
    if dimension {
        code.push(Op::Ldarg1 as u8);
    }
    code.push(Op::Callvirt as u8);
    code.extend(make_token(TableId::MemberRef, 1).to_le_bytes());
    code.push(Op::Ret as u8);
    image[BODY] = (code.len() as u8) << 2 | 2;
    image[BODY + 1..BODY + 1 + code.len()].copy_from_slice(&code);

    let mut strings = vec![0];
    let [namespace, array, query, member] = ["System", "Array", "Query", method].map(|name| {
        let index = strings.len() as u16;
        strings.extend_from_slice(name.as_bytes());
        strings.push(0);
        index
    });
    // Length-prefixed signatures for the static caller and the instance member.
    let (blobs, member_sig): (&[u8], u16) = if dimension {
        (&[0, 6, 0, 2, 8, 0x1d, 8, 8, 4, 0x20, 1, 8, 8], 8)
    } else {
        (&[0, 5, 0, 1, 8, 0x1d, 8, 3, 0x20, 0, 8], 7)
    };

    let mut tables = vec![0, 0, 0, 0, 2, 0, 0, 1];
    let valid = (1u64 << TableId::TypeRef as u8)
        | (1 << TableId::MethodDef as u8)
        | (1 << TableId::MemberRef as u8);
    tables.extend(valid.to_le_bytes());
    tables.extend(0u64.to_le_bytes());
    tables.extend([1u32; 3].into_iter().flat_map(u32::to_le_bytes));
    tables.extend([0, array, namespace].into_iter().flat_map(u16::to_le_bytes)); // TypeRef
    tables.extend((BODY as u32).to_le_bytes());
    let method_def = [0, 0x16, query, 1, 1];
    let member_ref = [9, member, member_sig]; // MemberRefParent = TypeRef(1)
    tables.extend(method_def.into_iter().flat_map(u16::to_le_bytes));
    tables.extend(member_ref.into_iter().flat_map(u16::to_le_bytes));

    let md = &mut image[MD..];
    md[..4].copy_from_slice(b"BSJB");
    md[18] = 3;
    let mut entry = 20;
    let mut offset = 0x50;
    for (name, bytes) in [
        ("#~", tables.as_slice()),
        ("#Strings", strings.as_slice()),
        ("#Blob", blobs),
    ] {
        md[entry..entry + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        md[entry + 4..entry + 8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        md[entry + 8..entry + 8 + name.len()].copy_from_slice(name.as_bytes());
        entry = (entry + 8 + name.len() + 1).next_multiple_of(4);
        md[offset..offset + bytes.len()].copy_from_slice(bytes);
        offset = (offset + bytes.len()).next_multiple_of(4);
    }
    let asm = Assembly::load_bytes(image, "ArrayQueries").expect("synthetic assembly must parse");
    Vm::new(asm, VmOptions::default())
}

fn test_vm() -> Vm {
    caller("get_Rank")
}

fn query(vm: &mut Vm, method: &str, args: &[Value]) -> Result<i32, Error> {
    match try_invoke(vm, "System.Array", method, args)? {
        IcallOutcome::Return(Value::I4(value)) => Ok(value),
        _ => panic!("System.Array::{method} did not return an Int32"),
    }
}

#[test]
fn callvirt_resolves_array_members_and_returns_the_stack_result() {
    for (method, empty, populated) in [
        ("get_Rank", 1, 1),
        ("get_Length", 0, 3),
        ("GetLength", 0, 3),
        ("GetLowerBound", 0, 0),
        ("GetUpperBound", -1, 2),
    ] {
        let mut vm = caller(method);
        for (length, expected) in [(0, empty), (3, populated)] {
            let array = vm.heap.alloc(Object::SzArray(vec![Value::I4(7); length]));
            let mut args = vec![Value::Ref(array)];
            if DIMENSION_METHODS.contains(&method) {
                args.push(Value::I4(0));
            }
            let result = vm.invoke(1, args).unwrap();
            assert_eq!(result, Value::I4(expected), "{method}, length {length}");
        }
    }
}

#[test]
fn callvirt_null_array_throws_only_for_strict_queries() {
    for null in [Value::Null, Value::Ref(NULL_REF)] {
        for method in ["get_Rank", "GetLength", "GetLowerBound", "GetUpperBound"] {
            let mut args = vec![null.clone()];
            if DIMENSION_METHODS.contains(&method) {
                args.push(Value::I4(-1)); // Null receiver takes precedence over invalid dimension.
            }
            let error = caller(method).invoke(1, args).unwrap_err();
            assert!(
                matches!(&error, Error::ManagedException(exc)
                    if exc.type_name == "System.NullReferenceException"),
                "{method} on {null:?}: {error}"
            );
        }
        let value = caller("get_Length").invoke(1, vec![null]).unwrap();
        assert_eq!(value, Value::I4(0));
    }
}

#[test]
fn callvirt_propagates_managed_dimension_errors() {
    for method in DIMENSION_METHODS {
        for dimension in [-1, 1] {
            let mut vm = caller(method);
            let array = vm.heap.alloc(Object::SzArray(vec![]));
            let args = vec![Value::Ref(array), Value::I4(dimension)];
            let error = vm.invoke(1, args).unwrap_err();
            assert!(
                matches!(&error, Error::ManagedException(exc)
                    if exc.type_name == "System.IndexOutOfRangeException"),
                "{method}, dimension {dimension}: {error}"
            );
        }
    }
}

#[test]
fn single_dimension_arrays_have_zero_based_inclusive_bounds() {
    let mut vm = test_vm();
    for (length, upper) in [(0, -1), (1, 0), (4, 3)] {
        let array = vm.heap.alloc(Object::SzArray(vec![Value::Null; length]));
        let args = [Value::Ref(array), Value::I4(0)];
        assert_eq!(query(&mut vm, "get_Rank", &args[..1]).unwrap(), 1);
        assert_eq!(query(&mut vm, "GetLength", &args).unwrap(), length as i32);
        assert_eq!(query(&mut vm, "GetLowerBound", &args).unwrap(), 0);
        assert_eq!(query(&mut vm, "GetUpperBound", &args).unwrap(), upper);
    }
}

#[test]
fn invalid_dimensions_raise_managed_index_errors() {
    let mut vm = test_vm();
    let array = vm.heap.alloc(Object::SzArray(vec![Value::I4(0); 3]));
    for method in DIMENSION_METHODS {
        for dimension in [-1, 1, i32::MAX] {
            let args = [Value::Ref(array), Value::I4(dimension)];
            let error = query(&mut vm, method, &args).unwrap_err();
            assert!(matches!(error, Error::ManagedException(exc)
                if exc.type_name == "System.IndexOutOfRangeException"));
        }
    }
}

#[test]
fn null_array_queries_throw_but_length_property_keeps_its_default() {
    let mut vm = test_vm();
    for null in [Value::Null, Value::Ref(NULL_REF)] {
        let args = [null, Value::I4(0)];
        assert_eq!(query(&mut vm, "get_Length", &args[..1]).unwrap(), 0);
        for method in ["get_Rank", "GetLength", "GetLowerBound", "GetUpperBound"] {
            let params = if method == "get_Rank" {
                &args[..1]
            } else {
                &args[..]
            };
            let error = query(&mut vm, method, params).unwrap_err();
            assert!(matches!(error, Error::ManagedException(exc)
                if exc.type_name == "System.NullReferenceException"));
        }
    }
}

#[test]
fn malformed_queries_are_runtime_errors() {
    let mut vm = test_vm();
    let array = Value::Ref(vm.heap.alloc(Object::SzArray(vec![])));
    let text = vm.new_string("not an array");
    for args in [
        vec![array.clone()],
        vec![array, Value::Null],
        vec![text, Value::I4(0)],
    ] {
        assert!(matches!(
            query(&mut vm, "GetLength", &args),
            Err(Error::Runtime(_))
        ));
    }
}
