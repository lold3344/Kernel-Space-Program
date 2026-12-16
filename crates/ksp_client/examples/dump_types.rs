//! Temporary diagnostic: dump TypeDef names from Assembly-CSharp.dll,
//! filterable by a substring passed as the first CLI argument.
//! Remove before committing.

use rustydotnet::assembly::Assembly;

fn main() {
    let dll = "C:/Steam/steamapps/common/Kerbal Space Program/KSP_x64_Data/Managed/Assembly-CSharp.dll";
    let data = std::fs::read(dll).unwrap();
    let asm = Assembly::load_bytes(data, dll).unwrap();
    let filter = std::env::args().nth(1).unwrap_or_default();
    let count = asm.md.rows(rustydotnet::md_tables::TableId::TypeDef);
    for rid in 1..=count {
        let row = asm.md.typedef_row(&asm.pe, rid).unwrap();
        let full = if row.namespace.is_empty() {
            row.name.clone()
        } else {
            format!("{}.{}", row.namespace, row.name)
        };
        if filter.is_empty() || full.contains(&filter) {
            println!("{rid}: {full}");
        }
    }
}
