//! Decoder for Unity's uncompressed, inline YAML Mesh vertex and index buffers.
use crate::unity::Document;
use yaml_rust2::Yaml;

#[derive(Debug, PartialEq)]
pub struct Mesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Option<Vec<[f32; 3]>>,
    pub tangents: Option<Vec<[f32; 4]>>,
    pub uv0: Option<Vec<[f32; 2]>>,
    pub indices: Vec<u32>,
    pub submeshes: Vec<SubMesh>,
}

#[derive(Debug, PartialEq)]
pub struct SubMesh {
    pub first_index: usize,
    pub index_count: usize,
    pub base_vertex: u32,
}

fn number(y: &Yaml, name: &str) -> Result<usize, String> {
    y[name]
        .as_i64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| format!("invalid or missing {name}"))
}

fn hex(y: &Yaml, name: &str) -> Result<Vec<u8>, String> {
    // 3.2: a pure-digit hex blob (`000102`) parses as Yaml::Integer, not a
    // string, because single quotes are that YAML version's hex marker. Recover
    // the digits from the integer so a mesh never silently fails to decode based
    // on whether its first byte happens to be a letter or a number.
    let text = match &y[name] {
        Yaml::String(s) => s.clone(),
        Yaml::Integer(n) => n.to_string(),
        _ => return Err(format!("missing hex {name}")),
    };
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return Err(format!("invalid hex {name}"));
    }
    text.as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let digit = |b: u8| {
                (b as char)
                    .to_digit(16)
                    .ok_or_else(|| format!("invalid hex {name}"))
            };
            Ok(((digit(pair[0])? << 4) | digit(pair[1])?) as u8)
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Channel {
    stream: usize,
    offset: usize,
    dimension: usize,
    format: usize,
}

fn format_size(format: usize) -> Result<usize, String> {
    match format {
        0 | 10 | 11 => Ok(4),
        1 | 4 | 5 | 8 | 9 => Ok(2),
        2 | 3 | 6 | 7 => Ok(1),
        _ => Err(format!("unsupported vertex channel format {format}")),
    }
}

fn half_to_f32(value: u16) -> f32 {
    let sign = ((value as u32) & 0x8000) << 16;
    let exponent = (value >> 10) & 0x1f;
    let fraction = (value & 0x3ff) as u32;
    let bits = match exponent {
        0 if fraction == 0 => sign,
        0 => {
            let shift = fraction.leading_zeros() - 21;
            sign | ((127 - 14 - shift) << 23) | ((fraction << shift & 0x3ff) << 13)
        }
        31 => sign | 0x7f80_0000 | (fraction << 13),
        _ => sign | (((exponent as u32) + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(bits)
}

impl Mesh {
    pub fn decode(document: &Document) -> Result<Self, String> {
        if document.class_id != 43 {
            return Err("expected Unity Mesh (class 43)".into());
        }
        let m = &document.data["Mesh"];
        let name = m["m_Name"].as_str().ok_or("missing mesh name")?.to_owned();
        if number(m, "m_MeshCompression")? != 0 {
            return Err("compressed meshes are unsupported".into());
        }
        if m["m_StreamData"]["size"].as_i64().unwrap_or(0) != 0 {
            return Err("external mesh data is unsupported".into());
        }
        let vd = &m["m_VertexData"];
        let count = number(vd, "m_VertexCount")?;
        let bytes = hex(vd, "_typelessdata")?;
        if bytes.len() != number(vd, "m_DataSize")? {
            return Err("vertex data size mismatch".into());
        }
        let raw_channels = vd["m_Channels"].as_vec().ok_or("missing vertex channels")?;
        let mut channels = Vec::with_capacity(raw_channels.len());
        let mut strides = Vec::<usize>::new();
        for c in raw_channels {
            // Unity stores channel flags in the high nibble (e.g. 0x34).
            let packed =
                u8::try_from(number(c, "dimension")?).map_err(|_| "invalid channel dimension")?;
            let dimension = usize::from(packed & 0x0f);
            if dimension > 4 {
                return Err("invalid channel dimension".into());
            }
            let stream = number(c, "stream")?;
            let offset = number(c, "offset")?;
            let format = number(c, "format")?;
            if dimension != 0 {
                let size = format_size(format)?;
                if stream > 15 {
                    return Err("invalid vertex stream".into());
                }
                if strides.len() <= stream {
                    strides.resize(stream + 1, 0);
                }
                let end = offset
                    .checked_add(dimension * size)
                    .ok_or("vertex channel overflow")?;
                strides[stream] = strides[stream].max(end);
            }
            channels.push(Channel {
                stream,
                offset,
                dimension,
                format,
            });
        }
        let mut starts = Vec::with_capacity(strides.len());
        let mut end = 0usize;
        for stride in &strides {
            end = end.checked_add(15).ok_or("vertex stream overflow")? & !15;
            starts.push(end);
            end = end
                .checked_add(stride.checked_mul(count).ok_or("vertex stream overflow")?)
                .ok_or("vertex stream overflow")?;
        }
        if end > bytes.len() {
            return Err("truncated vertex streams".into());
        }
        let read_channel = |index: usize, dim: usize| -> Result<Option<Vec<Vec<f32>>>, String> {
            let Some(c) = channels.get(index) else {
                return Ok(None);
            };
            if c.dimension == 0 {
                return Ok(None);
            }
            if c.dimension < dim || (c.dimension != dim && !(index == 1 && c.dimension == 4)) {
                return Err(format!("unexpected dimension for channel {index}"));
            }
            if c.format != 0 && c.format != 1 {
                return Err(format!(
                    "unsupported format {} for channel {index}",
                    c.format
                ));
            }
            let size = format_size(c.format)?;
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let start = starts[c.stream] + i * strides[c.stream] + c.offset;
                let values = bytes[start..start + dim * size]
                    .chunks_exact(size)
                    .map(|v| {
                        if size == 4 {
                            f32::from_le_bytes([v[0], v[1], v[2], v[3]])
                        } else {
                            half_to_f32(u16::from_le_bytes([v[0], v[1]]))
                        }
                    })
                    .collect();
                out.push(values);
            }
            Ok(Some(out))
        };
        // Keep serialized values in Unity's native convention. The camera adapter
        // handles Unity's +Z-forward view separately; UV.y is likewise kept raw
        // because flipping it is a texture-upload convention, not mesh decoding.
        let positions = read_channel(0, 3)?
            .ok_or("missing positions")?
            .into_iter()
            .map(|v| [v[0], v[1], v[2]])
            .collect();
        let normals =
            read_channel(1, 3)?.map(|v| v.into_iter().map(|x| [x[0], x[1], x[2]]).collect());
        let tangents =
            read_channel(2, 4)?.map(|v| v.into_iter().map(|x| [x[0], x[1], x[2], x[3]]).collect());
        let uv0 = read_channel(4, 2)?.map(|v| v.into_iter().map(|x| [x[0], x[1]]).collect());
        let width = match number(m, "m_IndexFormat")? {
            0 => 2,
            1 => 4,
            _ => return Err("unsupported index format".into()),
        };
        let index_bytes = hex(m, "m_IndexBuffer")?;
        if index_bytes.len() % width != 0 {
            return Err("misaligned index buffer".into());
        }
        let indices: Vec<u32> = index_bytes
            .chunks_exact(width)
            .map(|b| {
                if width == 2 {
                    u16::from_le_bytes([b[0], b[1]]) as u32
                } else {
                    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
                }
            })
            .collect();
        let mut submeshes = Vec::new();
        for sub in m["m_SubMeshes"].as_vec().ok_or("missing submeshes")? {
            if number(sub, "topology")? != 0 {
                return Err("unsupported non-triangle topology".into());
            }
            let first_byte = number(sub, "firstByte")?;
            let index_count = number(sub, "indexCount")?;
            if first_byte % width != 0 || index_count % 3 != 0 {
                return Err("invalid triangle submesh range".into());
            }
            let first_index = first_byte / width;
            let last = first_index
                .checked_add(index_count)
                .ok_or("submesh range overflow")?;
            let slice = indices
                .get(first_index..last)
                .ok_or("submesh exceeds index buffer")?;
            let base_vertex =
                u32::try_from(number(sub, "baseVertex")?).map_err(|_| "base vertex overflow")?;
            if slice.iter().any(|&i| {
                i.checked_add(base_vertex)
                    .is_none_or(|v| v as usize >= count)
            }) {
                return Err("submesh index exceeds vertex count".into());
            }
            submeshes.push(SubMesh {
                first_index,
                index_count,
                base_vertex,
            });
        }
        Ok(Self {
            name,
            positions,
            normals,
            tangents,
            uv0,
            indices,
            submeshes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unity::parse;

    fn fixture() -> String {
        "--- !u!43 &43\nMesh:\n  m_Name: triangle\n  m_MeshCompression: 0\n  m_IndexFormat: 0\n  m_IndexBuffer: '000001000200'\n  m_SubMeshes:\n  - {firstByte: 0, indexCount: 3, topology: 0, baseVertex: 0}\n  m_VertexData:\n    m_VertexCount: 3\n    m_DataSize: 36\n    m_Channels:\n    - {stream: 0, offset: 0, format: 0, dimension: 3}\n    _typelessdata: '0000803f0000000000000000000000000000803f0000000000000000000000000000803f'\n".into()
    }
    fn decode(s: &str) -> Result<Mesh, String> {
        Mesh::decode(&parse(s)?[0])
    }
    #[test]
    fn decodes_triangle_and_rejects_bad_data() {
        let input = fixture();
        let m = decode(&input).unwrap();
        assert_eq!(m.positions, vec![[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]);
        assert_eq!(m.indices, [0, 1, 2]);
        assert!(decode(&input.replace("indexCount: 3", "indexCount: 6")).is_err());
        assert!(decode(&input.replace("format: 0, dimension", "format: 99, dimension")).is_err());
        assert!(decode(&input.replace("000001000200", "000001000300")).is_err());
    }
    #[test]
    fn channel_flags_must_fit_in_one_byte() {
        let input = fixture();
        assert!(decode(&input.replace("dimension: 3", "dimension: 51")).is_ok());
        assert!(decode(&input.replace("dimension: 3", "dimension: 259")).is_err());
    }

    #[test]
    fn half_values_and_ignored_channel_stride() {
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0xc000), -2.0);
        assert_eq!(half_to_f32(1), 2f32.powi(-24));
        assert!(half_to_f32(0x7e00).is_nan());
        let input = fixture()
            .replace("m_DataSize: 36", "m_DataSize: 48")
            .replace("    _typelessdata:", "    - {stream: 0, offset: 0, format: 0, dimension: 0}\n    - {stream: 0, offset: 0, format: 0, dimension: 0}\n    - {stream: 0, offset: 12, format: 10, dimension: 1}\n    _typelessdata:")
            .replace("0000803f0000000000000000000000000000803f0000000000000000000000000000803f", "0000803f0000000000000000ffffffff000000000000803f00000000ffffffff00000000000000000000803fffffffff");
        assert_eq!(
            decode(&input).unwrap().positions,
            vec![[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]
        );
    }

    #[test]
    fn preserves_unity_position_axes_and_uv_origin() {
        // Unity stores UVs bottom-origin. This fixture intentionally uses a
        // non-symmetric V value so a decoder-side flip would be observable.
        let mut bytes = Vec::new();
        for (position, uv) in [
            ([1.0_f32, 2.0, 3.0], [0.125_f32, 0.25]),
            ([-4.0, 5.0, -6.0], [0.5, 0.75]),
            ([7.0, -8.0, 9.0], [1.0, 0.875]),
        ] {
            for value in position.into_iter().chain(uv) {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let input = format!(
            "--- !u!43 &43\nMesh:\n  m_Name: uv_axes\n  m_MeshCompression: 0\n  m_IndexFormat: 0\n  m_IndexBuffer: '000001000200'\n  m_SubMeshes:\n  - {{firstByte: 0, indexCount: 3, topology: 0, baseVertex: 0}}\n  m_VertexData:\n    m_VertexCount: 3\n    m_DataSize: 60\n    m_Channels:\n    - {{stream: 0, offset: 0, format: 0, dimension: 3}}\n    - {{stream: 0, offset: 0, format: 0, dimension: 0}}\n    - {{stream: 0, offset: 0, format: 0, dimension: 0}}\n    - {{stream: 0, offset: 0, format: 0, dimension: 0}}\n    - {{stream: 0, offset: 12, format: 0, dimension: 2}}\n    _typelessdata: '{hex}'\n"
        );
        let mesh = decode(&input).unwrap();
        assert_eq!(mesh.positions[0], [1.0, 2.0, 3.0]);
        assert_eq!(mesh.positions[1], [-4.0, 5.0, -6.0]);
        assert_eq!(
            mesh.uv0.unwrap(),
            [[0.125, 0.25], [0.5, 0.75], [1.0, 0.875]]
        );
    }

    #[test]
    fn real_mixed_format_meshes_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let root = root.join("Assets/Mesh");
        for name in [
            "arm_r_pivotA01_7.asset",
            "Antena.001.asset",
            "coronamesh.asset",
        ] {
            let Ok(input) = std::fs::read_to_string(root.join(name)) else {
                continue;
            };
            let mesh = decode(&input).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!mesh.positions.is_empty());
            assert!(mesh.normals.is_some());
            assert!(mesh.uv0.is_some());
        }
    }

    #[test]
    fn preserves_serialized_mesh_name() {
        let input = fixture().replace("m_Name: triangle", "m_Name: triangle_0");
        assert_eq!(decode(&input).unwrap().name, "triangle_0");
    }

    #[test]
    fn real_mesh_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let mesh_dir = root.join("Assets/Mesh");
        let candidates = [
            "GeoSphere1000mSphereMapped_0.asset",
            "GeoSphere1000mSphereMapped.asset",
        ];
        let path = candidates
            .iter()
            .map(|name| mesh_dir.join(name))
            .find(|path| path.is_file())
            .unwrap_or_else(|| {
                panic!(
                    "GeoSphere1000mSphereMapped mesh missing from {} (tried {})",
                    mesh_dir.display(),
                    candidates.join(", ")
                )
            });
        let input =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let m = decode(&input).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let file_stem = path.file_stem().unwrap().to_string_lossy();
        assert_eq!(
            m.name, file_stem,
            "serialized name should identify its asset file"
        );
        assert_eq!(m.positions.len(), 16131);
        assert_eq!(m.indices.len(), 96000);
        assert_eq!(&m.indices[..3], &[0, 1, 2]);
        assert_eq!(m.normals.as_ref().unwrap().len(), 16131);
        assert_eq!(m.tangents.as_ref().unwrap().len(), 16131);
        assert_eq!(m.uv0.as_ref().unwrap().len(), 16131);
    }
}
