//! Index Unity asset GUIDs from sidecar `.meta` files.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Maps case-insensitive Unity GUIDs to the corresponding asset paths.
#[derive(Debug, Default)]
pub struct GuidIndex {
    assets: HashMap<String, PathBuf>,
}

impl GuidIndex {
    /// Recursively index a directory. Symlinks are not followed.
    /// Invalid metadata, duplicate GUIDs and I/O errors are reported rather than ignored.
    pub fn scan(root: impl AsRef<Path>) -> io::Result<Self> {
        let mut index = Self::default();
        index.scan_directory(checked_root(root.as_ref())?)?;
        Ok(index)
    }

    /// Rebuild the index while reusing unchanged metadata from a persistent cache.
    /// A corrupt or unrelated cache is ignored. Cache write errors are reported.
    pub fn scan_cached(root: impl AsRef<Path>, cache: impl AsRef<Path>) -> io::Result<Self> {
        let root = fs::canonicalize(checked_root(root.as_ref())?)?;
        let cache = cache.as_ref();
        let parent = fs::canonicalize(
            cache
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        if parent.starts_with(&root)
            || fs::symlink_metadata(cache).is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cache must be outside the asset root and not a symlink",
            ));
        }
        let previous = read_cache(cache, &root).unwrap_or_default();
        let mut current = HashMap::new();
        let mut index = Self::default();
        scan_cached_directory(&root, &previous, &mut current, &mut index)?;
        write_cache(cache, &root, &current)?;
        Ok(index)
    }

    fn scan_directory(&mut self, directory: &Path) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                self.scan_directory(&path)?;
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "meta") {
                self.insert_meta(&path)?;
            }
        }
        Ok(())
    }

    fn insert_meta(&mut self, path: &Path) -> io::Result<()> {
        let contents = fs::read_to_string(path)?;
        let mut guids = contents
            .strip_prefix('\u{feff}')
            .unwrap_or(&contents)
            .lines()
            .filter_map(|line| line.strip_prefix("guid:"));
        let raw = guids
            .next()
            .ok_or_else(|| invalid(path, "missing top-level guid"))?
            .trim();
        if guids.next().is_some() || !valid_guid(raw) {
            return Err(invalid(path, "invalid or repeated top-level guid"));
        }
        let guid = raw.to_ascii_lowercase();
        // Remove the final `.meta`, preserving any existing asset extension.
        let asset = path.with_file_name(
            path.file_stem()
                .ok_or_else(|| invalid(path, "missing asset name"))?,
        );
        if let Some(previous) = self.assets.get(&guid) {
            return Err(invalid(
                path,
                &format!(
                    "duplicate GUID {guid} (already indexed at {})",
                    previous.display()
                ),
            ));
        }
        self.assets.insert(guid, asset);
        Ok(())
    }

    /// Resolve a GUID to an asset path. Unknown or malformed GUIDs return `None`.
    pub fn resolve(&self, guid: &str) -> Option<&Path> {
        if !valid_guid(guid) {
            return None;
        }
        self.assets
            .get(&guid.to_ascii_lowercase())
            .map(PathBuf::as_path)
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }
}

fn checked_root(root: &Path) -> io::Result<&Path> {
    if fs::symlink_metadata(root)?.is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "asset root must not be a symlink",
        ));
    }
    Ok(root)
}

// v1 could miss a repeated GUID when the first key followed a BOM.
const CACHE_VERSION: &str = "ksp-guid-cache-v2";

// Cache records are advisory: directory enumeration still detects additions and removals.
// A content digest avoids stale results even when timestamps or sizes are preserved.
type Cache = HashMap<PathBuf, (u64, String)>;

fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

fn scan_cached_directory(
    dir: &Path,
    previous: &Cache,
    current: &mut Cache,
    index: &mut GuidIndex,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            scan_cached_directory(&path, previous, current, index)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "meta") {
            let bytes = fs::read(&path)?;
            let hash = digest(&bytes);
            let guid = if let Some((_, guid)) = previous.get(&path).filter(|(old, _)| *old == hash)
            {
                guid.clone()
            } else {
                // Keep the existing validation and duplicate semantics.
                let mut one = GuidIndex::default();
                one.insert_meta(&path)?;
                one.assets.into_keys().next().expect("one metadata entry")
            };
            let asset = path.with_file_name(
                path.file_stem()
                    .ok_or_else(|| invalid(&path, "missing asset name"))?,
            );
            if let Some(old) = index.assets.insert(guid.clone(), asset) {
                return Err(invalid(
                    &path,
                    &format!(
                        "duplicate GUID {guid} (already indexed at {})",
                        old.display()
                    ),
                ));
            }
            current.insert(path, (hash, guid));
        }
    }
    Ok(())
}

fn encode(s: &str) -> String {
    s.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}
fn decode(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let bytes = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    String::from_utf8(bytes).ok()
}
fn read_cache(path: &Path, root: &Path) -> Option<Cache> {
    let contents = fs::read_to_string(path).ok()?;
    let mut lines = contents.lines();
    if lines.next()? != CACHE_VERSION || decode(lines.next()?)? != root.to_str()? {
        return None;
    }
    let mut result = Cache::new();
    for line in lines {
        let mut fields = line.split(' ');
        let path = PathBuf::from(decode(fields.next()?)?);
        let hash = u64::from_str_radix(fields.next()?, 16).ok()?;
        let guid = fields.next()?;
        if fields.next().is_some()
            || !valid_guid(guid)
            || !path.starts_with(root)
            || result
                .insert(path, (hash, guid.to_ascii_lowercase()))
                .is_some()
        {
            return None;
        }
    }
    Some(result)
}
fn write_cache(path: &Path, root: &Path, entries: &Cache) -> io::Result<()> {
    let Some(root) = root.to_str() else {
        return Ok(());
    };
    let mut output = format!("{CACHE_VERSION}\n{}\n", encode(root));
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    for (path, (hash, guid)) in entries {
        if let Some(path) = path.to_str() {
            output.push_str(&format!("{} {hash:016x} {guid}\n", encode(path)));
        }
    }
    fs::write(path, output)
}

fn valid_guid(guid: &str) -> bool {
    guid.len() == 32 && guid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn invalid(path: &Path, message: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {message}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "ksp-guid-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn indexes_nested_assets_and_resolves_case_insensitively() {
        let dir = TempDir::new();
        fs::create_dir(dir.0.join("nested")).unwrap();
        fs::write(dir.0.join("nested/ship.prefab.meta"), "fileFormatVersion: 2\nguid: ABCDEF0123456789abcdef0123456789\nImporter:\n  guid: ignored\n").unwrap();
        fs::write(
            dir.0.join("folder.meta"),
            "guid: 11111111111111111111111111111111\n",
        )
        .unwrap();
        let index = GuidIndex::scan(&dir.0).unwrap();
        assert_eq!(index.len(), 2);
        assert_eq!(
            index.resolve("abcdef0123456789ABCDEF0123456789"),
            Some(dir.0.join("nested/ship.prefab").as_path())
        );
        assert_eq!(
            index.resolve("11111111111111111111111111111111"),
            Some(dir.0.join("folder").as_path())
        );
        assert!(index.resolve("bad").is_none());
        assert!(index.resolve("22222222222222222222222222222222").is_none());
    }

    #[test]
    fn rejects_bad_and_duplicate_guids() {
        let dir = TempDir::new();
        let meta = dir.0.join("a.meta");
        fs::write(&meta, "guid: invalid\n").unwrap();
        assert_eq!(
            GuidIndex::scan(&dir.0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::write(&meta, "guid: abcdef0123456789abcdef0123456789\n").unwrap();
        fs::write(
            dir.0.join("b.meta"),
            "guid: ABCDEF0123456789ABCDEF0123456789\n",
        )
        .unwrap();
        assert_eq!(
            GuidIndex::scan(&dir.0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn cache_tracks_changes_and_recovers_corruption() {
        let dir = TempDir::new();
        let root = dir.0.join("assets");
        fs::create_dir(&root).unwrap();
        let cache = dir.0.join("cache");
        let meta = root.join("a.mat.meta");
        fs::write(&meta, "guid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n").unwrap();
        assert_eq!(GuidIndex::scan_cached(&root, &cache).unwrap().len(), 1);
        assert_eq!(GuidIndex::scan_cached(&root, &cache).unwrap().len(), 1);
        fs::write(&meta, "guid: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n").unwrap();
        let index = GuidIndex::scan_cached(&root, &cache).unwrap();
        assert!(index.resolve("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_none());
        assert!(index.resolve("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").is_some());
        fs::write(&cache, "corrupt").unwrap();
        assert_eq!(GuidIndex::scan_cached(&root, &cache).unwrap().len(), 1);
        fs::remove_file(meta).unwrap();
        assert!(GuidIndex::scan_cached(&root, &cache).unwrap().is_empty());
    }

    #[test]
    fn indexes_bom_prefixed_guid_and_rejects_repetition() {
        let dir = TempDir::new();
        let root = dir.0.join("assets");
        fs::create_dir(&root).unwrap();
        let cache = dir.0.join("cache");
        let meta = root.join("sample.meta");
        let guid = "0123456789abcdef0123456789abcdef";
        let header = format!("\u{feff}guid: {guid}\r\n");
        fs::write(&meta, &header).unwrap();
        assert!(GuidIndex::scan(&root).unwrap().resolve(guid).is_some());
        for _ in 0..2 {
            let index = GuidIndex::scan_cached(&root, &cache).unwrap();
            assert!(index.resolve(guid).is_some());
        }
        fs::write(&meta, format!("{header}guid: {guid}\n")).unwrap();
        for scan in [
            GuidIndex::scan(&root),
            GuidIndex::scan_cached(&root, &cache),
        ] {
            assert_eq!(scan.unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn skips_nested_symlinks_and_rejects_symlink_roots() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir;

        let dir = TempDir::new();
        let root = dir.0.join("assets");
        let outside = dir.0.join("outside");
        let link = root.join("linked");
        let cache = dir.0.join("cache");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("sample.meta"), "guid: invalid").unwrap();
        if let Err(err) = symlink_dir(&outside, &link) {
            #[cfg(windows)]
            if err.raw_os_error() == Some(1314) {
                eprintln!("Skipping: Windows symlink privilege unavailable");
                return;
            }
            panic!("{err}");
        }
        assert!(GuidIndex::scan(&root).unwrap().is_empty());
        assert!(GuidIndex::scan_cached(&root, &cache).unwrap().is_empty());
        for scan in [
            GuidIndex::scan(&link),
            GuidIndex::scan_cached(&link, &cache),
        ] {
            assert_eq!(scan.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn empty_and_missing_directories() {
        let dir = TempDir::new();
        assert!(GuidIndex::scan(&dir.0).unwrap().is_empty());
        assert!(GuidIndex::scan(dir.0.join("missing")).is_err());
    }
}
