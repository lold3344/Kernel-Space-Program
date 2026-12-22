//! Decoder for Unity YAML Material documents. References are preserved, not resolved.

use std::collections::BTreeMap;
use yaml_rust2::Yaml;

#[derive(Debug, Clone, PartialEq)]
pub struct AssetReference {
    pub file_id: i64,
    pub guid: Option<String>,
    pub asset_type: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextureEnvironment {
    pub texture: AssetReference,
    pub scale: [f64; 2],
    pub offset: [f64; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Material {
    pub file_id: i64,
    pub name: String,
    pub shader: AssetReference,
    pub textures: BTreeMap<String, TextureEnvironment>,
    pub colors: BTreeMap<String, [f64; 4]>,
    pub floats: BTreeMap<String, f64>,
    pub render_type: Option<String>,
    pub render_queue: i64,
}

/// Parse a single Unity class 21 material document.
pub fn parse(input: &str) -> Result<Material, String> {
    let mut docs = crate::unity::parse(input)?;
    if docs.len() != 1 || docs[0].class_id != 21 || docs[0].stripped {
        return Err("expected one non-stripped Unity Material document (class 21)".into());
    }
    let doc = docs.remove(0);
    let material = &doc.data["Material"];
    mapping(material, "Material")?;
    let name = material["m_Name"]
        .as_str()
        .ok_or("missing or invalid m_Name")?
        .to_owned();
    let shader = reference(&material["m_Shader"], "m_Shader")?;
    let saved = &material["m_SavedProperties"];
    mapping(saved, "m_SavedProperties")?;
    let mut textures = BTreeMap::new();
    for (name, value) in properties(&saved["m_TexEnvs"], "m_TexEnvs")? {
        let env = TextureEnvironment {
            texture: reference(&value["m_Texture"], &format!("{name}.m_Texture"))?,
            scale: vector::<2>(&value["m_Scale"], ["x", "y"], &name)?,
            offset: vector::<2>(&value["m_Offset"], ["x", "y"], &name)?,
        };
        if textures.insert(name.clone(), env).is_some() {
            return Err(format!("duplicate texture property {name}"));
        }
    }
    let mut colors = BTreeMap::new();
    for (name, value) in properties(&saved["m_Colors"], "m_Colors")? {
        let color = vector::<4>(value, ["r", "g", "b", "a"], &name)?;
        if colors.insert(name.clone(), color).is_some() {
            return Err(format!("duplicate color property {name}"));
        }
    }
    let mut floats = BTreeMap::new();
    for (name, value) in properties(&saved["m_Floats"], "m_Floats")? {
        let number = number(value).ok_or_else(|| format!("invalid float {name}"))?;
        if floats.insert(name.clone(), number).is_some() {
            return Err(format!("duplicate float property {name}"));
        }
    }
    Ok(Material {
        file_id: doc.file_id,
        name,
        shader,
        textures,
        colors,
        floats,
        render_type: material["stringTagMap"]["RenderType"]
            .as_str()
            .map(str::to_owned),
        render_queue: match &material["m_CustomRenderQueue"] {
            Yaml::BadValue => -1,
            value => value.as_i64().ok_or("invalid m_CustomRenderQueue")?,
        },
    })
}

fn mapping<'a>(value: &'a Yaml, context: &str) -> Result<&'a yaml_rust2::yaml::Hash, String> {
    value
        .as_hash()
        .ok_or_else(|| format!("missing or invalid mapping {context}"))
}

// AssetRipper emits mappings; some Unity versions emit sequences of single-property mappings.
fn properties<'a>(value: &'a Yaml, context: &str) -> Result<Vec<(String, &'a Yaml)>, String> {
    if matches!(value, Yaml::BadValue) {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    let maps: Vec<&Yaml> = match value {
        Yaml::Array(items) => items.iter().collect(),
        Yaml::Hash(_) => vec![value],
        _ => return Err(format!("invalid property collection {context}")),
    };
    for map in maps {
        for (key, value) in mapping(map, context)? {
            let name = key
                .as_str()
                .ok_or_else(|| format!("invalid property name in {context}"))?;
            result.push((name.to_owned(), value));
        }
    }
    Ok(result)
}

fn reference(value: &Yaml, context: &str) -> Result<AssetReference, String> {
    mapping(value, context)?;
    let file_id = value["fileID"]
        .as_i64()
        .ok_or_else(|| format!("missing or invalid fileID in {context}"))?;
    let guid = match &value["guid"] {
        Yaml::BadValue => None,
        Yaml::String(guid) if guid.len() == 32 && guid.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Some(guid.clone())
        }
        _ => return Err(format!("invalid guid in {context}")),
    };
    let asset_type = match &value["type"] {
        Yaml::BadValue => None,
        value => Some(
            value
                .as_i64()
                .ok_or_else(|| format!("invalid type in {context}"))?,
        ),
    };
    Ok(AssetReference {
        file_id,
        guid,
        asset_type,
    })
}

fn number(value: &Yaml) -> Option<f64> {
    let n = match value {
        Yaml::Integer(n) => *n as f64,
        Yaml::Real(n) => n.parse().ok()?,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn vector<const N: usize>(
    value: &Yaml,
    keys: [&str; N],
    context: &str,
) -> Result<[f64; N], String> {
    mapping(value, context)?;
    let mut result = [0.0; N];
    for (index, key) in keys.iter().enumerate() {
        result[index] =
            number(&value[*key]).ok_or_else(|| format!("missing or invalid {key} in {context}"))?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "--- !u!21 &2100000\nMaterial:\n  m_Name: MunScaledSpace\n  m_Shader: {fileID: 4800000, guid: 0d59b7d1c1c733345ad87bd2f1ee7f64, type: 3}\n  m_SavedProperties:\n    m_TexEnvs:\n      _MainTex:\n        m_Texture: {fileID: 2800000, guid: cb8744523b486d74dadb8a2b1ffe5273, type: 3}\n        m_Scale: {x: 2, y: 3}\n        m_Offset: {x: -0.5, y: 0.25}\n      _ResourceMap:\n        m_Texture: {fileID: 0}\n        m_Scale: {x: 1, y: 1}\n        m_Offset: {x: 0, y: 0}\n    m_Floats: {_Opacity: 1}\n    m_Colors: {_Color: {r: 0.7238806, g: 0.73468477, b: 0.73468477, a: 1}}\n";

    #[test]
    fn decodes_references_and_saved_values() {
        let m = parse(SAMPLE).unwrap();
        assert_eq!(m.name, "MunScaledSpace");
        assert_eq!(m.shader.file_id, 4800000);
        assert_eq!(
            m.shader.guid.as_deref(),
            Some("0d59b7d1c1c733345ad87bd2f1ee7f64")
        );
        assert_eq!(m.textures["_MainTex"].scale, [2.0, 3.0]);
        assert_eq!(m.textures["_MainTex"].offset, [-0.5, 0.25]);
        assert_eq!(m.textures["_MainTex"].texture.file_id, 2800000);
        assert_eq!(m.textures["_ResourceMap"].texture.guid, None);
        assert_eq!(m.colors["_Color"], [0.7238806, 0.73468477, 0.73468477, 1.0]);
        assert_eq!(m.floats["_Opacity"], 1.0);
    }

    #[test]
    fn rejects_missing_or_invalid_values() {
        assert!(parse(&SAMPLE.replace("x: 2, y: 3", "x: 2")).is_err());
        assert!(parse(&SAMPLE.replace("fileID: 4800000", "fileID: nope")).is_err());
        assert!(parse(&SAMPLE.replace("--- !u!21", "--- !u!1")).is_err());
        assert!(parse(&SAMPLE.replace("a: 1", "a: nope")).is_err());
    }

    #[test]
    fn defaults_render_queue_only_when_absent() {
        let input = "--- !u!21 &1\nMaterial:\n  m_Name: test\n  m_Shader: {fileID: 0}\n  m_SavedProperties: {}\n";
        assert_eq!(parse(input).unwrap().render_queue, -1);
        let queued = format!("{input}  m_CustomRenderQueue: 2450\n");
        assert_eq!(parse(&queued).unwrap().render_queue, 2450);
        assert_eq!(
            parse(&queued.replace("2450", "oops")).unwrap_err(),
            "invalid m_CustomRenderQueue"
        );
    }

    #[test]
    fn supports_sequence_properties_and_absent_sections() {
        let input = "--- !u!21 &1\nMaterial:\n  m_Name: test\n  m_Shader: {fileID: 0}\n  m_SavedProperties:\n    m_Colors:\n    - _Tint: {r: 1, g: 2, b: 3, a: 4}\n";
        let m = parse(input).unwrap();
        assert_eq!(m.colors["_Tint"], [1.0, 2.0, 3.0, 4.0]);
        assert!(m.textures.is_empty());
        assert!(
            parse(&input.replace(
                "    - _Tint:",
                "    - _Tint: {r: 0, g: 0, b: 0, a: 0}\n    - _Tint:"
            ))
            .is_err()
        );
    }

    #[test]
    fn original_material_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let path = root.join("Assets/Material/MunScaledSpace.mat");
        if !path.is_file() {
            return;
        }
        let m = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(m.name, "MunScaledSpace");
        assert_eq!(
            m.textures["_MainTex"].texture.guid.as_deref(),
            Some("cb8744523b486d74dadb8a2b1ffe5273")
        );
        assert_eq!(m.textures["_ResourceMap"].texture.file_id, 0);
        assert_eq!(m.colors["_RimColor"], [0.26, 0.19, 0.16, 0.0]);
    }
}
