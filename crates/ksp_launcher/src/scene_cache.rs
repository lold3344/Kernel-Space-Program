//! Disk cache of parsed Unity source documents, independent of compiled assets.
//!
//! Increment VERSION when the parser's semantics or the representation changes.
//! Cache files are disposable and must not be treated as authenticated data.
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ksp_assets::unity::{self, Document, Scene};
use yaml_rust2::{Yaml, yaml::Hash};

const VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"KSPSCN01";
const MAX_DEPTH: usize = 128;

#[derive(Debug)]
pub enum CacheStatus {
    Hit,
    Miss,
    Rebuilt(String),
    NotStored(String),
}

#[derive(Debug)]
pub struct CachedScene {
    pub scene: Scene,
    pub status: CacheStatus,
}

#[derive(Debug, Clone)]
pub struct SceneCache {
    directory: PathBuf,
}

impl SceneCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    /// Content-addressed location; callers may use this to inspect or remove entries.
    pub fn entry_path(&self, source: &str) -> PathBuf {
        let mut hash = blake3::Hasher::new();
        hash.update(b"ksp-scene-documents\0");
        hash.update(&VERSION.to_le_bytes());
        hash.update(source.as_bytes());
        self.directory
            .join(format!("{}.scene", hash.finalize().to_hex()))
    }

    /// Parse a source snapshot on a miss; cache errors do not prevent loading.
    /// A hit restores all parsed documents without running the Unity YAML parser.
    pub fn load(&self, source: &str) -> Result<CachedScene, String> {
        let path = self.entry_path(source);
        let reason = match std::fs::read(&path) {
            Ok(bytes) => match decode(&bytes, source) {
                Ok(scene) => {
                    return Ok(CachedScene {
                        scene,
                        status: CacheStatus::Hit,
                    });
                }
                Err(e) => Some(e),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => Some(format!("cache read: {e}")),
        };
        let scene = Scene::from_documents(unity::parse(source)?)?;
        let status = match encode(&scene, source)
            .and_then(|bytes| store(&path, &bytes).map_err(|e| e.to_string()))
        {
            Ok(()) => reason.map_or(CacheStatus::Miss, CacheStatus::Rebuilt),
            Err(e) => CacheStatus::NotStored(e),
        };
        Ok(CachedScene { scene, status })
    }

    /// Read a UTF-8 Unity source file and load its current content snapshot.
    pub fn load_file(&self, path: &Path) -> Result<CachedScene, String> {
        let source = std::fs::read_to_string(path).map_err(|e| format!("source read: {e}"))?;
        self.load(&source)
    }
}

fn store(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing cache directory"))?;
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn number(out: &mut Vec<u8>, n: u64) {
    out.extend_from_slice(&n.to_le_bytes());
}
fn string(out: &mut Vec<u8>, s: &str) {
    number(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}
fn value(out: &mut Vec<u8>, v: &Yaml, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("YAML nesting too deep for cache".into());
    }
    match v {
        Yaml::Real(s) => {
            out.push(0);
            string(out, s);
        }
        Yaml::Integer(n) => {
            out.push(1);
            out.extend_from_slice(&n.to_le_bytes());
        }
        Yaml::String(s) => {
            out.push(2);
            string(out, s);
        }
        Yaml::Boolean(b) => {
            out.push(3);
            out.push(u8::from(*b));
        }
        Yaml::Array(a) => {
            out.push(4);
            number(out, a.len() as u64);
            for v in a {
                value(out, v, depth + 1)?;
            }
        }
        Yaml::Hash(h) => {
            out.push(5);
            number(out, h.len() as u64);
            for (k, v) in h {
                value(out, k, depth + 1)?;
                value(out, v, depth + 1)?;
            }
        }
        Yaml::Alias(n) => {
            out.push(6);
            number(out, *n as u64);
        }
        Yaml::Null => out.push(7),
        Yaml::BadValue => out.push(8),
    }
    Ok(())
}
fn encode(scene: &Scene, source: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(blake3::hash(source.as_bytes()).as_bytes());
    number(&mut out, scene.documents().len() as u64);
    for doc in scene.documents() {
        out.extend_from_slice(&doc.class_id.to_le_bytes());
        out.extend_from_slice(&doc.file_id.to_le_bytes());
        out.push(u8::from(doc.stripped));
        value(&mut out, &doc.data, 0)?;
    }
    let checksum = blake3::hash(&out);
    out.extend_from_slice(checksum.as_bytes());
    Ok(out)
}
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("length overflow")?;
        let bytes = self.bytes.get(self.pos..end).ok_or("truncated entry")?;
        self.pos = end;
        Ok(bytes)
    }
    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn len(&mut self, min_width: usize) -> Result<usize, String> {
        let n = usize::try_from(self.u64()?).map_err(|_| "length overflow")?;
        if n > (self.bytes.len() - self.pos) / min_width {
            return Err("invalid length".into());
        }
        Ok(n)
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.len(1)?;
        Ok(std::str::from_utf8(self.take(n)?)
            .map_err(|_| "invalid UTF-8")?
            .to_owned())
    }
    fn value(&mut self, depth: usize) -> Result<Yaml, String> {
        if depth > MAX_DEPTH {
            return Err("YAML nesting too deep".into());
        }
        Ok(match self.byte()? {
            0 => Yaml::Real(self.string()?),
            1 => Yaml::Integer(i64::from_le_bytes(self.take(8)?.try_into().unwrap())),
            2 => Yaml::String(self.string()?),
            3 => Yaml::Boolean(match self.byte()? {
                0 => false,
                1 => true,
                _ => return Err("invalid boolean".into()),
            }),
            4 => {
                let n = self.len(1)?;
                let mut a = Vec::with_capacity(n);
                for _ in 0..n {
                    a.push(self.value(depth + 1)?);
                }
                Yaml::Array(a)
            }
            5 => {
                let n = self.len(2)?;
                let mut h = Hash::new();
                for _ in 0..n {
                    let k = self.value(depth + 1)?;
                    let v = self.value(depth + 1)?;
                    if h.insert(k, v).is_some() {
                        return Err("duplicate mapping key".into());
                    }
                }
                Yaml::Hash(h)
            }
            6 => Yaml::Alias(usize::try_from(self.u64()?).map_err(|_| "alias overflow")?),
            7 => Yaml::Null,
            8 => Yaml::BadValue,
            _ => return Err("invalid YAML tag".into()),
        })
    }
}
fn decode(bytes: &[u8], source: &str) -> Result<Scene, String> {
    let end = bytes.len().checked_sub(32).ok_or("missing checksum")?;
    let (payload, checksum) = bytes.split_at(end);
    if blake3::hash(payload).as_bytes() != checksum {
        return Err("checksum mismatch".into());
    }
    let mut r = Reader {
        bytes: payload,
        pos: 0,
    };
    if r.take(8)? != MAGIC || r.take(4)? != VERSION.to_le_bytes() {
        return Err("format version mismatch".into());
    }
    if r.take(32)? != blake3::hash(source.as_bytes()).as_bytes() {
        return Err("source hash mismatch".into());
    }
    let n = r.len(14)?;
    if n == 0 {
        return Err("empty scene".into());
    }
    let mut docs = Vec::with_capacity(n);
    for _ in 0..n {
        let class_id = i32::from_le_bytes(r.take(4)?.try_into().unwrap());
        let file_id = i64::from_le_bytes(r.take(8)?.try_into().unwrap());
        let stripped = match r.byte()? {
            0 => false,
            1 => true,
            _ => return Err("invalid stripped flag".into()),
        };
        let data = r.value(0)?;
        if !matches!(data, Yaml::Hash(_)) {
            return Err("invalid document root".into());
        }
        docs.push(Document {
            class_id,
            file_id,
            stripped,
            data,
        });
    }
    if r.pos != payload.len() {
        return Err("trailing data".into());
    }
    Scene::from_documents(docs)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SOURCE: &str = "--- !u!1 &42\nGameObject:\n  m_Name: Rocket\n  m_Component:\n  - component: {fileID: 43}\n--- !u!4 &43 stripped\nTransform:\n  m_Father: {fileID: 0}\n";
    #[test]
    fn cold_warm_corruption_and_change() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SceneCache::new(dir.path().join("cache"));
        let source_path = dir.path().join("source.unity");
        std::fs::write(&source_path, SOURCE).unwrap();
        let cold = cache.load_file(&source_path).unwrap();
        assert!(matches!(cold.status, CacheStatus::Miss));
        let warm = cache.load_file(&source_path).unwrap();
        assert!(matches!(warm.status, CacheStatus::Hit));
        for (a, b) in cold.scene.documents().iter().zip(warm.scene.documents()) {
            assert_eq!(
                (a.class_id, a.file_id, a.stripped, &a.data),
                (b.class_id, b.file_id, b.stripped, &b.data)
            );
        }
        assert_eq!(
            warm.scene.game_object_components(42).unwrap()[0]
                .unwrap()
                .file_id,
            43
        );
        let path = cache.entry_path(SOURCE);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[45] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        assert!(matches!(
            cache.load(SOURCE).unwrap().status,
            CacheStatus::Rebuilt(_)
        ));
        assert!(matches!(
            cache.load(SOURCE).unwrap().status,
            CacheStatus::Hit
        ));
        let changed = SOURCE.replace("Rocket", "Ship");
        std::fs::write(&source_path, &changed).unwrap();
        let result = cache.load_file(&source_path).unwrap();
        assert!(matches!(result.status, CacheStatus::Miss));
        assert_eq!(
            result.scene.document(42).unwrap().data["GameObject"]["m_Name"].as_str(),
            Some("Ship")
        );
        assert_ne!(cache.entry_path(SOURCE), cache.entry_path(&changed));
    }
    #[test]
    fn invalid_entries_and_source_errors() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SceneCache::new(dir.path());
        assert!(cache.load("invalid").is_err());
        let scene = Scene::from_documents(unity::parse(SOURCE).unwrap()).unwrap();
        let mut encoded = encode(&scene, SOURCE).unwrap();
        assert!(decode(&encoded, "other").is_err());
        encoded[8] ^= 1;
        let end = encoded.len() - 32;
        let hash = blake3::hash(&encoded[..end]);
        encoded[end..].copy_from_slice(hash.as_bytes());
        assert!(decode(&encoded, SOURCE).is_err());
        assert!(decode(&encoded[..20], SOURCE).is_err());
    }
}
