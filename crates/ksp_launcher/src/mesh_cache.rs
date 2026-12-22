//! Content-addressed disk cache for decoded Unity YAML meshes.
//!
//! Bump `VERSION` whenever the decoder semantics or this encoding change. Cache
//! files are disposable; an unreadable or corrupt entry is decoded again.
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ksp_assets::{
    mesh::{Mesh, SubMesh},
    unity,
};
use rayon::prelude::*;

const VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"KSPMESH\0";

/// One source and the local Unity file ID of the mesh to decode.
#[derive(Debug, Clone, Copy)]
pub struct MeshRequest<'a> {
    pub yaml: &'a str,
    pub file_id: i64,
}

/// What happened when loading an entry. Cache I/O failures are non-fatal.
#[derive(Debug)]
pub enum CacheStatus {
    Hit,
    Miss,
    Rebuilt(String),
    NotStored(String),
}

#[derive(Debug)]
pub struct CachedMesh {
    pub mesh: Mesh,
    pub status: CacheStatus,
}

#[derive(Debug, Clone)]
pub struct MeshCache {
    directory: PathBuf,
}

impl MeshCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    /// Stable location for a source snapshot and ID, independent of source path.
    pub fn entry_path(&self, yaml: &str, file_id: i64) -> PathBuf {
        let mut h = blake3::Hasher::new();
        h.update(b"ksp-mesh-cache\0");
        h.update(&VERSION.to_le_bytes());
        h.update(&file_id.to_le_bytes());
        h.update(yaml.as_bytes());
        self.directory
            .join(format!("{}.mesh", h.finalize().to_hex()))
    }

    /// Load from disk or decode the specified class-43 document on a miss.
    pub fn load(&self, yaml: &str, file_id: i64) -> Result<CachedMesh, String> {
        let path = self.entry_path(yaml, file_id);
        let miss = match std::fs::read(&path) {
            Ok(bytes) => match decode_entry(&bytes, yaml, file_id) {
                Ok(mesh) => {
                    return Ok(CachedMesh {
                        mesh,
                        status: CacheStatus::Hit,
                    });
                }
                Err(error) => Some(error),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => Some(format!("cache read: {e}")),
        };
        let docs = unity::parse(yaml)?;
        let mut matching = docs.iter().filter(|d| d.file_id == file_id);
        let doc = matching
            .next()
            .ok_or_else(|| format!("Unity file ID {file_id} not found"))?;
        if matching.next().is_some() {
            return Err(format!("duplicate Unity file ID {file_id}"));
        }
        let mesh = Mesh::decode(doc)?;
        let status = match store(&path, &encode_entry(&mesh, yaml, file_id)) {
            Ok(()) => match miss {
                Some(reason) => CacheStatus::Rebuilt(reason),
                None => CacheStatus::Miss,
            },
            Err(e) => CacheStatus::NotStored(format!("cache write: {e}")),
        };
        Ok(CachedMesh { mesh, status })
    }

    /// Independent loads run on rayon's pool; results retain request order.
    pub fn load_parallel(&self, requests: &[MeshRequest<'_>]) -> Vec<Result<CachedMesh, String>> {
        requests
            .par_iter()
            .map(|r| self.load(r.yaml, r.file_id))
            .collect()
    }
}

fn store(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing cache directory"))?;
    std::fs::create_dir_all(parent)?;
    // Same-directory temporary file and atomic replacement prevent partial reads.
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn put_vec<const N: usize>(out: &mut Vec<u8>, values: &[[f32; N]]) {
    put_u64(out, values.len() as u64);
    for row in values {
        for value in row {
            out.extend_from_slice(&value.to_bits().to_le_bytes());
        }
    }
}
fn put_optional<const N: usize>(out: &mut Vec<u8>, values: &Option<Vec<[f32; N]>>) {
    match values {
        None => out.push(0),
        Some(v) => {
            out.push(1);
            put_vec(out, v);
        }
    }
}
fn encode_entry(mesh: &Mesh, yaml: &str, id: i64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(blake3::hash(yaml.as_bytes()).as_bytes());
    put_u64(&mut out, mesh.name.len() as u64);
    out.extend_from_slice(mesh.name.as_bytes());
    put_vec(&mut out, &mesh.positions);
    put_optional(&mut out, &mesh.normals);
    put_optional(&mut out, &mesh.tangents);
    put_optional(&mut out, &mesh.uv0);
    put_u64(&mut out, mesh.indices.len() as u64);
    for i in &mesh.indices {
        out.extend_from_slice(&i.to_le_bytes());
    }
    put_u64(&mut out, mesh.submeshes.len() as u64);
    for s in &mesh.submeshes {
        put_u64(&mut out, s.first_index as u64);
        put_u64(&mut out, s.index_count as u64);
        out.extend_from_slice(&s.base_vertex.to_le_bytes());
    }
    let checksum = blake3::hash(&out);
    out.extend_from_slice(checksum.as_bytes());
    out
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("cache length overflow")?;
        let b = self.bytes.get(self.pos..end).ok_or("truncated cache")?;
        self.pos = end;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn length(&mut self, width: usize) -> Result<usize, String> {
        let n = usize::try_from(self.u64()?).map_err(|_| "cache length overflow")?;
        if n > (self.bytes.len() - self.pos) / width {
            return Err("invalid cache length".into());
        }
        Ok(n)
    }
    fn vec<const N: usize>(&mut self) -> Result<Vec<[f32; N]>, String> {
        let n = self.length(N * 4)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let mut row = [0.0; N];
            for value in &mut row {
                *value = f32::from_bits(self.u32()?);
            }
            out.push(row);
        }
        Ok(out)
    }
    fn optional<const N: usize>(&mut self) -> Result<Option<Vec<[f32; N]>>, String> {
        match self.take(1)?[0] {
            0 => Ok(None),
            1 => Ok(Some(self.vec()?)),
            _ => Err("invalid optional tag".into()),
        }
    }
}
fn decode_entry(bytes: &[u8], yaml: &str, id: i64) -> Result<Mesh, String> {
    let payload_len = bytes
        .len()
        .checked_sub(32)
        .ok_or("truncated cache checksum")?;
    let (payload, checksum) = bytes.split_at(payload_len);
    if blake3::hash(payload).as_bytes() != checksum {
        return Err("cache checksum mismatch".into());
    }
    let mut r = Reader {
        bytes: payload,
        pos: 0,
    };
    if r.take(8)? != MAGIC || r.u32()? != VERSION {
        return Err("cache format mismatch".into());
    }
    if r.take(8)? != id.to_le_bytes() || r.take(32)? != blake3::hash(yaml.as_bytes()).as_bytes() {
        return Err("cache source mismatch".into());
    }
    let name_len = r.length(1)?;
    let name = std::str::from_utf8(r.take(name_len)?)
        .map_err(|_| "invalid cache name")?
        .to_owned();
    let positions = r.vec()?;
    let normals = r.optional()?;
    let tangents = r.optional()?;
    let uv0 = r.optional()?;
    let count = r.length(4)?;
    let mut indices = Vec::with_capacity(count);
    for _ in 0..count {
        indices.push(r.u32()?);
    }
    let count = r.length(20)?;
    let mut submeshes = Vec::with_capacity(count);
    for _ in 0..count {
        submeshes.push(SubMesh {
            first_index: usize::try_from(r.u64()?).map_err(|_| "index overflow")?,
            index_count: usize::try_from(r.u64()?).map_err(|_| "index count overflow")?,
            base_vertex: r.u32()?,
        });
    }
    if r.pos != payload.len() {
        return Err("trailing cache data".into());
    }
    Ok(Mesh {
        name,
        positions,
        normals,
        tangents,
        uv0,
        indices,
        submeshes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const YAML: &str = "--- !u!43 &43\nMesh:\n  m_Name: triangle\n  m_MeshCompression: 0\n  m_IndexFormat: 0\n  m_IndexBuffer: '000001000200'\n  m_SubMeshes:\n  - {firstByte: 0, indexCount: 3, topology: 0, baseVertex: 0}\n  m_VertexData:\n    m_VertexCount: 3\n    m_DataSize: 36\n    m_Channels:\n    - {stream: 0, offset: 0, format: 0, dimension: 3}\n    _typelessdata: '0000803f0000000000000000000000000000803f0000000000000000000000000000803f'\n";
    #[test]
    fn cold_warm_parallel_and_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let cache = MeshCache::new(dir.path());
        let cold = cache.load(YAML, 43).unwrap();
        assert!(matches!(cold.status, CacheStatus::Miss));
        let warm = cache.load_parallel(&[
            MeshRequest {
                yaml: YAML,
                file_id: 43,
            },
            MeshRequest {
                yaml: YAML,
                file_id: 43,
            },
        ]);
        for item in warm {
            let item = item.unwrap();
            assert!(matches!(item.status, CacheStatus::Hit));
            assert_eq!(cold.mesh, item.mesh);
        }
        let path = cache.entry_path(YAML, 43);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[10] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        let rebuilt = cache.load(YAML, 43).unwrap();
        assert!(matches!(rebuilt.status, CacheStatus::Rebuilt(_)));
        assert_eq!(cold.mesh, rebuilt.mesh);
        assert!(matches!(
            cache.load(YAML, 43).unwrap().status,
            CacheStatus::Hit
        ));
        assert!(cache.load(YAML, 44).is_err());
        assert_ne!(cache.entry_path(YAML, 43), cache.entry_path(YAML, 44));
        assert_ne!(
            cache.entry_path(YAML, 43),
            cache.entry_path(&format!("{YAML}\n"), 43)
        );
    }
    #[test]
    fn roundtrip_all_fields_and_bad_lengths() {
        let mesh = Mesh {
            name: "тест".into(),
            positions: vec![[1., 2., 3.]],
            normals: Some(vec![[4., 5., 6.]]),
            tangents: Some(vec![[7., 8., 9., 10.]]),
            uv0: Some(vec![[11., 12.]]),
            indices: vec![0, 0, 0],
            submeshes: vec![SubMesh {
                first_index: 0,
                index_count: 3,
                base_vertex: 0,
            }],
        };
        let bytes = encode_entry(&mesh, YAML, 43);
        assert_eq!(decode_entry(&bytes, YAML, 43).unwrap(), mesh);
        assert!(decode_entry(&bytes[..bytes.len() - 1], YAML, 43).is_err());
        assert!(decode_entry(&bytes, YAML, 44).is_err());
    }
}
