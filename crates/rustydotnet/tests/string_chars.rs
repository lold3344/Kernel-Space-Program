use rustydotnet::Error;
use rustydotnet::assembly::Assembly;
use rustydotnet::icall::{IcallOutcome, try_invoke};
use rustydotnet::interp::{Vm, VmOptions};
use rustydotnet::values::Value;

fn test_vm() -> Vm {
    let bytes = include_bytes!("fixtures/hello.dll");
    let asm = Assembly::load_bytes(bytes.to_vec(), "hello.dll").expect("fixture must parse");
    Vm::new(asm, VmOptions::default())
}

#[test]
fn string_length_and_chars_use_utf16_code_units() {
    let mut vm = test_vm();
    let text = vm.new_string("A\u{10400}é");
    let length = try_invoke(
        &mut vm,
        "System.String",
        "get_Length",
        std::slice::from_ref(&text),
    );
    assert!(matches!(length, Ok(IcallOutcome::Return(Value::I4(4)))));

    for (index, expected) in [0x41, 0xd801, 0xdc00, 0xe9].into_iter().enumerate() {
        let args = [text.clone(), Value::I4(index as i32)];
        let result = try_invoke(&mut vm, "System.String", "get_Chars", &args).unwrap();
        let IcallOutcome::Return(value) = result else {
            panic!("get_Chars did not return a value");
        };
        assert_eq!(value, Value::I4(expected), "UTF-16 index {index}");
    }
}

#[test]
fn string_chars_throws_managed_bounds_exception() {
    let mut vm = test_vm();
    for (text, index) in [
        ("", 0),
        ("\u{10400}", -1),
        ("\u{10400}", 2),
        ("a", i32::MAX),
    ] {
        let args = [vm.new_string(text), Value::I4(index)];
        let result = try_invoke(&mut vm, "System.String", "get_Chars", &args);
        assert!(matches!(result, Err(Error::ManagedException(exc))
            if exc.type_name == "System.IndexOutOfRangeException"));
    }
}

#[test]
fn string_chars_distinguishes_null_from_invalid_arguments() {
    let mut vm = test_vm();
    let args = [Value::Null, Value::I4(0)];
    let result = try_invoke(&mut vm, "System.String", "get_Chars", &args);
    assert!(matches!(result, Err(Error::ManagedException(exc))
        if exc.type_name == "System.NullReferenceException"));

    let args = [vm.new_string("abc"), Value::Null];
    assert!(matches!(
        try_invoke(&mut vm, "System.String", "get_Chars", &args),
        Err(Error::Runtime(_))
    ));
}
