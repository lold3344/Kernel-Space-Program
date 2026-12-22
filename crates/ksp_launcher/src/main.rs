use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

// UTF-8 paths use '/' as a separator; bytes outside printable ASCII, '%', and
// backslash are percent-encoded. This also keeps tabs and newlines unambiguous.
fn encode_path(path: &Path) -> io::Result<String> {
    let mut result = String::new();
    for component in path.components() {
        let component = component.as_os_str().to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "file name is not valid UTF-8")
        })?;
        if !result.is_empty() {
            result.push('/');
        }
        for byte in component.bytes() {
            if (0x20..=0x7e).contains(&byte) && byte != b'%' && byte != b'\\' {
                result.push(char::from(byte));
            } else {
                use std::fmt::Write as _;
                write!(result, "%{byte:02X}").expect("writing to String cannot fail");
            }
        }
    }
    Ok(result)
}

fn inventory(root: &Path) -> io::Result<Vec<(String, u64)>> {
    let mut files = Vec::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            let entry = entry?;
            let relative = dir.join(entry.file_name());
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                dirs.push(relative);
            } else if metadata.is_file() {
                files.push((encode_path(&relative)?, metadata.len()));
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported file type: {}", entry.path().display()),
                ));
            }
        }
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

fn run(root: &Path, output: &Path) -> io::Result<()> {
    let root = fs::canonicalize(root)?;
    if !fs::metadata(&root)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "GameData must be a directory",
        ));
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent)?;
    if parent.starts_with(&root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "manifest must be outside GameData",
        ));
    }
    let name = output
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "manifest needs a file name"))?;
    let files = inventory(&root)?;
    // Never overwrite an existing file, including hard links or symlinks to input.
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(parent.join(name))?;
    writeln!(
        out,
        "# ksp-inventory-v1: percent-encoded UTF-8 path<TAB>size in bytes"
    )?;
    for (path, size) in files {
        writeln!(out, "{path}\t{size}")?;
    }
    out.flush()
}

fn main() {
    let mut args = env::args_os().skip(1);
    let (Some(root), Some(output), None) = (args.next(), args.next(), args.next()) else {
        eprintln!("Usage: ksp_launcher <GameData directory> <new manifest path>");
        std::process::exit(2);
    };
    if let Err(error) = run(Path::new(&root), Path::new(&output)) {
        eprintln!("Inventory failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            loop {
                let path = env::temp_dir().join(format!(
                    "ksp-inventory-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("temporary directory: {e}"),
                }
            }
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn sorted_inventory_and_escaping() {
        let temp = Temp::new();
        let root = temp.0.join("GameData");
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::write(root.join("z%file"), b"abc").unwrap();
        fs::write(root.join("nested").join("é.txt"), b"hello").unwrap();
        let output = temp.0.join("manifest");
        run(&root, &output).unwrap();
        assert_eq!(
            fs::read_to_string(output).unwrap(),
            "# ksp-inventory-v1: percent-encoded UTF-8 path<TAB>size in bytes\nnested/%C3%A9.txt\t5\nz%25file\t3\n"
        );
        assert_eq!(fs::read(root.join("z%file")).unwrap(), b"abc");
    }

    #[test]
    fn rejects_existing_output_and_inside_root() {
        let temp = Temp::new();
        let root = temp.0.join("GameData");
        fs::create_dir(&root).unwrap();
        let input = root.join("asset");
        fs::write(&input, b"original").unwrap();
        assert!(run(&root, &input).is_err());
        assert!(run(&root, &root.join("new")).is_err());
        let output = temp.0.join("existing");
        fs::write(&output, b"untouched").unwrap();
        assert!(run(&root, &output).is_err());
        assert_eq!(fs::read(&output).unwrap(), b"untouched");
        assert_eq!(fs::read(&input).unwrap(), b"original");
    }

    #[test]
    fn missing_input_and_output_parent_fail() {
        let temp = Temp::new();
        assert!(run(&temp.0.join("missing"), &temp.0.join("out")).is_err());
        assert!(run(&temp.0, &temp.0.join("missing").join("out")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed() {
        use std::os::unix::fs::symlink;
        let temp = Temp::new();
        let root = temp.0.join("GameData");
        fs::create_dir(&root).unwrap();
        symlink(&temp.0, root.join("loop")).unwrap();
        assert!(inventory(&root).unwrap().is_empty());
    }
}
