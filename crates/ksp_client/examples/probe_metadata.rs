//! Диагностический пример: разбирает токены, встречающиеся в IL целевых
//! методов LoadingScreen (Awake/LoadSystems/UpdateProgressBar), и проверяет
//! содержимое MethodSpec, MethodDef 5334 и GenericParam-таблицы.
//!
//! Запуск: `cargo run -p ksp_client --example probe_metadata`
//! Не коммитить (см. «Заметки по гигиене» в TODO.md).

use rustydotnet::assembly::Assembly;
use rustydotnet::md_tables::{token_rid, token_table, TableId};

fn token_of_operand(s: &str) -> Option<u32> {
    let inner = s.strip_prefix("Token(")?.strip_suffix(')')?;
    inner.parse().ok()
}

fn main() {
    let asm_path = r"C:\Steam\steamapps\common\Kerbal Space Program\KSP_x64_Data\Managed\Assembly-CSharp.dll";
    let asm = Assembly::load(asm_path).expect("load Assembly-CSharp.dll");

    // --- IL операнды целевых методов (из `disasm --json`) -----------------
    let operand_strs: Vec<(&str, String)> = {
        let mut v = vec![];
        for (label, rid) in [("Awake", 5331u32), ("LoadSystems", 5335), ("UpdateProgressBar", 5336)] {
            let row = asm.md.methoddef_row(&asm.pe, rid).expect("methoddef row");
            let body = rustydotnet::il::MethodBody::decode(&asm.pe, row.rva).expect("decode body");
            for ins in &body.instrs {
                let op = format!("{:?}", ins.operand);
                v.push((label, op));
            }
            let _ = rid;
        }
        v
    };

    println!("== token resolution for Awake/LoadSystems/UpdateProgressBar ==");
    for (label, op) in &operand_strs {
        let Some(t) = token_of_operand(op) else { continue };
        let table = token_table(t);
        let rid = token_rid(t);
        let desc = match table {
            Some(TableId::MethodDef) => {
                let row = asm.md.methoddef_row(&asm.pe, rid).expect("methoddef");
                let owner = asm
                    .typedef_of_method(rid)
                    .map(|td| {
                        let trow = asm.md.typedef_row(&asm.pe, td).expect("typedef");
                        format!("{}::{}", trow.name, row.name)
                    })
                    .unwrap_or_else(|| format!("?::{}", row.name));
                format!("MethodDef {owner}")
            }
            Some(TableId::MemberRef) => {
                let row = asm.md.memberref_row(&asm.pe, rid).expect("memberref");
                let cls = match row.class.0 {
                    TableId::TypeRef => {
                        let tr = asm.md.typeref_row(&asm.pe, row.class.1).expect("typeref");
                        format!("{}/{}", tr.namespace, tr.name)
                    }
                    TableId::TypeDef => {
                        let td = asm.md.typedef_row(&asm.pe, row.class.1).expect("typedef");
                        format!("typedef:{}/{}", td.namespace, td.name)
                    }
                    TableId::TypeSpec => {
                        let spec = asm.md.typespec_row(&asm.pe, row.class.1).expect("typespec");
                        format!("TypeSpec[{}] {:?}", row.class.1, spec.signature)
                    }
                    other => format!("{other:?}[{}]", row.class.1),
                };
                format!("MemberRef {cls}::{}", row.name)
            }
            Some(TableId::Field) => {
                let row = asm.md.field_row(&asm.pe, rid).expect("field");
                format!("Field {}", row.name)
            }
            Some(TableId::UserStrings) => {
                let s = asm.read_user_string(t).unwrap_or_default();
                format!("ldstr {s:?}")
            }
            other => format!("{other:?}[{rid}]"),
        };
        println!("  {label:18} IL token 0x{t:08X} -> {desc}");
    }

    // --- GenericParam таблица ---------------------------------------------
    let gp = asm.md.rows(TableId::GenericParam);
    let ms = asm.md.rows(TableId::MethodSpec);
    let ts = asm.md.rows(TableId::TypeSpec);
    println!("rows: GenericParam={gp} MethodSpec={ms} TypeSpec={ts}");

    // --- MethodDef 5334 (ожидается MoveNext стейт-машины LoadSystems) -----
    if asm.md.rows(TableId::MethodDef) >= 5334 {
        let row = asm.md.methoddef_row(&asm.pe, 5334).expect("5334");
        let owner = asm.typedef_of_method(5334).map(|td| {
            let trow = asm.md.typedef_row(&asm.pe, td).expect("typedef");
            (td, trow.name, trow.namespace)
        });
        println!("MethodDef 5334 = '{}' rva=0x{:X} owner={:?}", row.name, row.rva, owner);
    }

    // --- typedef 382/383 (ожидается LoadingScreen/LoadingSystem) ----------
    for td in [382u32, 383] {
        let trow = asm.md.typedef_row(&asm.pe, td).expect("typedef");
        println!("TypeDef {td} = {}.{}", trow.namespace, trow.name);
    }
}
