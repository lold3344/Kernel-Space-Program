//! Standalone, content-addressed PNG texture cache. Meshes and metadata are not handled.

pub mod mesh_cache;
pub mod scene_cache;

use ksp_assets::texture::{decode_png, Texture};
use rayon::prelude::*;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAGIC: &[u8; 8] = b"KSPPNG01";
const HEADER: usize = 8 + 32 + 4 + 4 + 1;

/// One successfully cached source. Decoded pixels are not retained in the report.
#[derive(Debug)]
pub struct CachedTexture {
    pub path: PathBuf,
    pub cache_hit: bool,
}

/// A source that could not be read, decoded, or cached.
#[derive(Debug)]
pub struct CacheError {
    pub path: PathBuf,
    pub message: String,
}

/// Results for all discovered PNGs. Errors do not prevent other files from being processed.
#[derive(Debug, Default)]
pub struct CacheReport {
    pub textures: Vec<CachedTexture>,
    pub errors: Vec<CacheError>,
    pub hits: usize,
    pub decoded: usize,
}

/// Called after each PNG completes. Calls are serialized, and `completed` increases from 1 to `total`.
#[derive(Debug)]
pub struct Progress<'a> {
    pub completed: usize,
    pub total: usize,
    pub path: &'a Path,
    pub cache_hit: Option<bool>,
}

impl Progress<'_> {
    /// Integer percentage, clamped to 100. An empty workload is complete.
    pub fn percent(&self) -> usize {
        if self.total == 0 {
            return 100;
        }
        ((self.completed.min(self.total) as u128 * 100) / self.total as u128) as usize
    }
}

/// Recursively discover PNG files and cache their decoded pixels in `cache_dir`.
/// Directory traversal errors are returned immediately; individual file errors appear in the report.
/// Symlinks are not followed. Callbacks run on Rayon worker threads.
pub fn cache_pngs<F>(root: &Path, cache_dir: &Path, progress: F) -> io::Result<CacheReport>
where
    F: Fn(Progress<'_>) + Send + Sync,
{
    let mut paths = Vec::new();
    discover(root, &mut paths)?;
    paths.sort();
    compile_pngs(&paths, cache_dir, progress)
}

/// Cache exactly the supplied paths, in input order, including duplicates.
/// Each path is attempted regardless of extension; file errors are reported individually.
/// Callbacks are serialized on Rayon workers. No callback is made for an empty list.
pub fn compile_pngs<F>(paths: &[PathBuf], cache_dir: &Path, progress: F) -> io::Result<CacheReport>
where
    F: Fn(Progress<'_>) + Send + Sync,
{
    fs::create_dir_all(cache_dir)?;
    let total = paths.len();
    let completed = Mutex::new(0usize);
    let results: Vec<_> = paths
        .par_iter()
        .map(|path| {
            let result = process(path, cache_dir);
            let mut count = completed.lock().unwrap_or_else(|e| e.into_inner());
            *count += 1;
            progress(Progress {
                completed: *count,
                total,
                path,
                cache_hit: result.as_ref().ok().map(|v| v.cache_hit),
            });
            result
        })
        .collect();
    let mut report = CacheReport::default();
    for result in results {
        match result {
            Ok(texture) => {
                if texture.cache_hit {
                    report.hits += 1;
                } else {
                    report.decoded += 1;
                }
                report.textures.push(texture);
            }
            Err(error) => report.errors.push(error),
        }
    }
    Ok(report)
}

fn discover(dir: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            discover(&entry.path(), paths)?;
        } else if kind.is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        {
            paths.push(entry.path());
        }
    }
    Ok(())
}

fn process(path: &Path, cache_dir: &Path) -> Result<CachedTexture, CacheError> {
    let run = || -> Result<bool, String> {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let hash = blake3::hash(&bytes);
        let cache_path = cache_dir.join(format!("{}.ksptex", hash.to_hex()));
        if let Ok(data) = fs::read(&cache_path) {
            if unpack(&data, hash.as_bytes()).is_some() {
                return Ok(true);
            }
        }
        let texture = decode_png(&bytes).map_err(|e| e.to_string())?;
        let data = pack(&texture, hash.as_bytes());
        let mut temp = tempfile::NamedTempFile::new_in(cache_dir).map_err(|e| e.to_string())?;
        temp.write_all(&data)
            .and_then(|_| temp.flush())
            .map_err(|e| e.to_string())?;
        temp.persist(&cache_path).map_err(|e| e.error.to_string())?;
        Ok(false)
    };
    run()
        .map(|cache_hit| CachedTexture {
            path: path.to_owned(),
            cache_hit,
        })
        .map_err(|message| CacheError {
            path: path.to_owned(),
            message,
        })
}

fn pack(texture: &Texture, source_hash: &[u8; 32]) -> Vec<u8> {
    let mut data = Vec::with_capacity(HEADER + texture.rgba.len() + 32);
    data.extend_from_slice(MAGIC);
    data.extend_from_slice(source_hash);
    data.extend_from_slice(&texture.width.to_le_bytes());
    data.extend_from_slice(&texture.height.to_le_bytes());
    data.push(u8::from(texture.srgb));
    data.extend_from_slice(&texture.rgba);
    let checksum = blake3::hash(&data);
    data.extend_from_slice(checksum.as_bytes());
    data
}

fn unpack(data: &[u8], source_hash: &[u8; 32]) -> Option<Texture> {
    if data.len() < HEADER + 32 || &data[..8] != MAGIC || &data[8..40] != source_hash {
        return None;
    }
    let payload_end = data.len() - 32;
    if blake3::hash(&data[..payload_end]).as_bytes() != &data[payload_end..] {
        return None;
    }
    let width = u32::from_le_bytes(data[40..44].try_into().ok()?);
    let height = u32::from_le_bytes(data[44..48].try_into().ok()?);
    let srgb = match data[48] {
        0 => false,
        1 => true,
        _ => return None,
    };
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || payload_end.checked_sub(HEADER)? != len {
        return None;
    }
    Some(Texture {
        width,
        height,
        srgb,
        rgba: data[HEADER..payload_end].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn png(pixel: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixel)
                .unwrap();
        }
        bytes
    }

    #[test]
    fn explicit_paths_and_progress() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let good = dir.path().join("image.data");
        let missing = dir.path().join("missing.png");
        let ignored = dir.path().join("ignored.png");
        fs::write(&good, png([9, 8, 7, 6])).unwrap();
        fs::write(&ignored, png([1, 1, 1, 1])).unwrap();
        let events = Mutex::new(Vec::new());
        let report = compile_pngs(&[good.clone(), missing.clone()], &cache, |p| {
            events
                .lock()
                .unwrap()
                .push((p.completed, p.total, p.percent(), p.cache_hit));
        })
        .unwrap();
        assert_eq!(
            (report.decoded, report.hits, report.errors.len()),
            (1, 0, 1)
        );
        assert_eq!(report.textures[0].path, good);
        assert_eq!(report.errors[0].path, missing);
        let events = events.into_inner().unwrap();
        assert_eq!(
            events.iter().map(|e| (e.0, e.1, e.2)).collect::<Vec<_>>(),
            [(1, 2, 50), (2, 2, 100)]
        );
        assert!(events.iter().any(|e| e.3.is_none()));
        assert!(events.iter().any(|e| e.3 == Some(false)));
        let empty = compile_pngs(&[], &cache, |_| panic!("empty workload callback")).unwrap();
        assert!(empty.textures.is_empty() && empty.errors.is_empty());
        let p = Progress {
            completed: usize::MAX,
            total: usize::MAX,
            path: &good,
            cache_hit: None,
        };
        assert_eq!(p.percent(), 100);
        let p = Progress {
            completed: usize::MAX,
            total: 0,
            path: &good,
            cache_hit: None,
        };
        assert_eq!(p.percent(), 100);
    }

    #[test]
    fn cold_warm_changed_and_corrupted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let nested = root.join("nested");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&nested).unwrap();
        let path = nested.join("image.PNG");
        fs::write(&path, png([1, 2, 3, 4])).unwrap();
        let calls = AtomicUsize::new(0);
        let run = || {
            cache_pngs(&root, &cache, |p| {
                assert_eq!((p.completed, p.total), (1, 1));
                calls.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap()
        };
        let cold = run();
        assert_eq!((cold.decoded, cold.hits, cold.errors.len()), (1, 0, 0));
        let cached = || {
            let hash = blake3::hash(&fs::read(&path).unwrap());
            unpack(
                &fs::read(cache.join(format!("{}.ksptex", hash.to_hex()))).unwrap(),
                hash.as_bytes(),
            )
            .unwrap()
        };
        let cold_texture = cached();
        assert_eq!(cold_texture.rgba, [1, 2, 3, 4]);
        assert_eq!(
            (cold_texture.width, cold_texture.height, cold_texture.srgb),
            (1, 1, true)
        );
        let warm = run();
        assert_eq!((warm.decoded, warm.hits), (0, 1));
        assert_eq!(cold_texture, cached());
        fs::write(&path, png([5, 6, 7, 8])).unwrap();
        let changed = run();
        assert_eq!((changed.decoded, changed.hits), (1, 0));
        assert_eq!(cached().rgba, [5, 6, 7, 8]);
        let hash = blake3::hash(&fs::read(&path).unwrap());
        fs::write(cache.join(format!("{}.ksptex", hash.to_hex())), b"broken").unwrap();
        assert_eq!(run().decoded, 1);
        assert_eq!(run().hits, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 5);
    }
}
