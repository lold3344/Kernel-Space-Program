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
        index.scan_directory(root.as_ref())?;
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
    fn empty_and_missing_directories() {
        let dir = TempDir::new();
        assert!(GuidIndex::scan(&dir.0).unwrap().is_empty());
        assert!(GuidIndex::scan(dir.0.join("missing")).is_err());
    }
}
