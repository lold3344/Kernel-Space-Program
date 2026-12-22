//! cargo run -p ksp_assets --example audit_assets -- <asset-directory>
//! Mass-parse every Unity YAML asset kind the `unity` parser supports
//! (.asset, .anim, .controller, .physicMaterial, .renderTexture,
//! .terrainlayer, .texture2D, .overrideController) and report per-extension,
//! per-class-id statistics. Structural audit only: no rendering, no script
//! execution, no prefab expansion.

use ksp_assets::unity;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

const EXTENSIONS: &[&str] = &[
    "asset",
    "anim",
    "controller",
    "physicMaterial",
    "renderTexture",
    "terrainlayer",
    "texture2D",
    "overrideController",
];

fn discover(dir: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            discover(&path, paths)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
        {
            paths.push(path);
        }
    }
    Ok(())
}

#[derive(Default)]
struct ExtStats {
    files: usize,
    parsed: usize,
    failed: usize,
    documents: usize,
    classes: BTreeMap<i32, usize>,
    errors: Vec<String>,
}

fn run(root: &Path, mut out: impl Write) -> io::Result<bool> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::other("expected a regular directory"));
    }
    let mut paths = Vec::new();
    discover(root, &mut paths)?;
    if paths.is_empty() {
        return Err(io::Error::other("no supported Unity asset files found"));
    }
    paths.sort();

    let mut by_ext: BTreeMap<String, ExtStats> = BTreeMap::new();
    let mut failures: Vec<(PathBuf, String)> = Vec::new();

    for path in &paths {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let stats = by_ext.entry(ext).or_default();
        stats.files += 1;
        match fs::read_to_string(path) {
            Err(e) => {
                stats.failed += 1;
                failures.push((path.clone(), format!("read (UTF-8 YAML only): {e}")));
            }
            Ok(text) => match unity::parse_as(&text, &path.to_string_lossy()) {
                Err(e) => {
                    stats.failed += 1;
                    stats.errors.push(e.clone());
                    failures.push((path.clone(), format!("parse: {e}")));
                }
                Ok(docs) => {
                    stats.parsed += 1;
                    stats.documents += docs.len();
                    for doc in &docs {
                        *stats.classes.entry(doc.class_id).or_default() += 1;
                    }
                }
            },
        }
    }

    let mut total_files = 0;
    let mut total_failed = 0;
    for (ext, stats) in &by_ext {
        total_files += stats.files;
        total_failed += stats.failed;
        let classes = stats
            .classes
            .iter()
            .map(|(id, n)| format!("{id}:{n}"))
            .collect::<Vec<_>>()
            .join(" ");
        writeln!(
            out,
            ".{ext}: files={} parsed={} failed={} documents={} classes=[{classes}]",
            stats.files, stats.parsed, stats.failed, stats.documents
        )?;
    }
    writeln!(out, "total files={total_files} failed={total_failed}")?;
    for (path, error) in failures.iter().take(40) {
        writeln!(out, "FAIL {}: {error}", path.display())?;
    }
    if failures.len() > 40 {
        writeln!(out, "... and {} more failures", failures.len() - 40)?;
    }
    Ok(total_failed == 0)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [root] = args.as_slice() else {
        eprintln!("usage: audit_assets <asset-directory>");
        return ExitCode::from(2);
    };
    let root = Path::new(root);
    match run(root, io::stdout().lock()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{}: {e}", root.display());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const CLIP: &str = "%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n--- !u!74 &7400000\nAnimationClip:\n  m_Name: test\n";
    const SETTINGS: &str = "%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n--- !u!114 &1\nMonoBehaviour:\n  m_Enabled: 1\n";

    fn fixture(files: &[(&str, &str)]) -> io::Result<(bool, String)> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("audit-assets-{}-{id}", std::process::id()));
        fs::create_dir(&root)?;
        for (name, data) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, data)?;
        }
        let mut output = Vec::new();
        let result = run(&root, &mut output);
        fs::remove_dir_all(root)?;
        Ok((result?, String::from_utf8(output).unwrap()))
    }

    #[test]
    fn parses_supported_extensions_and_reports_classes() {
        let (ok, log) = fixture(&[
            ("a.anim", CLIP),
            ("nested/b.ASSET", SETTINGS),
            ("c.prefab", CLIP), // out of scope: scenes audit handles prefabs
            ("d.anim.bak", "invalid"),
        ])
        .unwrap();
        assert!(ok, "{log}");
        assert!(
            log.contains(".anim: files=1 parsed=1 failed=0 documents=1 classes=[74:1]"),
            "{log}"
        );
        assert!(
            log.contains(".asset: files=1 parsed=1 failed=0 documents=1 classes=[114:1]"),
            "{log}"
        );
        assert!(log.contains("total files=2 failed=0"), "{log}");
    }

    #[test]
    fn reports_failures_and_continues() {
        let (ok, log) =
            fixture(&[("good.anim", CLIP), ("bad.anim", "not yaml at all {{{")]).unwrap();
        assert!(!ok);
        assert!(log.contains(".anim: files=2 parsed=1 failed=1"), "{log}");
        assert!(log.contains("FAIL"), "{log}");
        assert!(log.contains("total files=2 failed=1"), "{log}");
    }

    #[test]
    fn rejects_empty_scan() {
        assert!(
            fixture(&[])
                .unwrap_err()
                .to_string()
                .contains("no supported")
        );
    }
}
