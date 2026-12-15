//! cargo run -p ksp_assets --example audit_scenes -- <asset-directory>
//! Structural Unity YAML audit only. No rendering, script execution or UI layout.

use ksp_assets::{
    guid::GuidIndex,
    prefab,
    scene_graph::SceneGraph,
    ui::{ComponentKind, UiComponents},
    unity::{self, Scene},
};
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

fn discover(dir: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            discover(&path, paths)?;
        } else if kind.is_file()
            && path.extension().is_some_and(|e| {
                e.eq_ignore_ascii_case("unity") || e.eq_ignore_ascii_case("prefab")
            })
        {
            paths.push(path);
        }
    }
    Ok(())
}

#[derive(Default)]
struct Report {
    counts: Vec<String>,
    errors: Vec<String>,
}

#[derive(Default)]
struct Totals {
    files: usize,
    parsed: usize,
    expanded: usize,
    graphs: usize,
    unknown: usize,
    failed: usize,
}

fn audit(
    path: &Path,
    index: &GuidIndex,
    report: &mut Report,
    totals: &mut Totals,
) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read (UTF-8 YAML only): {e}"))?;
    let source = unity::parse(&text)
        .and_then(Scene::from_documents)
        .map_err(|e| format!("parse: {e}"))?;
    totals.parsed += 1;
    let docs = source.documents();
    let instances = docs.iter().filter(|d| d.class_id == 1001).count();
    report.counts.push(format!(
        "documents={} source_prefabs={instances}",
        docs.len()
    ));
    let scene = prefab::expand(&source, |guid| {
        let asset = index
            .resolve(guid)
            .ok_or_else(|| format!("unresolved GUID {guid}"))?;
        if !asset
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("prefab"))
        {
            return Err(format!("unsupported prefab source {}", asset.display()));
        }
        if !fs::symlink_metadata(asset)
            .map_err(|e| format!("{}: {e}", asset.display()))?
            .is_file()
        {
            return Err(format!("not a regular prefab file: {}", asset.display()));
        }
        fs::read_to_string(asset).map_err(|e| format!("{}: {e}", asset.display()))
    })
    .map_err(|e| format!("prefab expansion: {e}"))?;
    totals.expanded += 1;

    let mut classes = BTreeMap::<i32, usize>::new();
    for doc in scene.documents() {
        *classes.entry(doc.class_id).or_default() += 1;
    }
    let objects = classes.get(&1).copied().unwrap_or_default();
    report.counts.push(format!(
        "expanded={} game_objects={objects}",
        scene.documents().len()
    ));
    classes.retain(|id, _| !matches!(id, 1 | 4 | 20 | 23 | 33 | 114 | 137 | 222..=224));
    if !classes.is_empty() {
        report
            .errors
            .push(format!("unsupported class IDs (id: count): {classes:?}"));
    }

    // UI inventory does not depend on a valid transform hierarchy.
    let ui = UiComponents::from_scene(&scene);
    let unknown = ui
        .components
        .iter()
        .filter(|c| c.kind == ComponentKind::MonoBehaviour)
        .count();
    report.counts.push(format!(
        "ui_inventory={} ui_diagnostics={}",
        ui.components.len(),
        ui.diagnostics.len()
    ));
    totals.unknown += unknown;
    if unknown != 0 {
        report.errors.push(format!(
            "unsupported unclassified MonoBehaviours: {unknown}"
        ));
    }
    for d in ui.diagnostics {
        report
            .errors
            .push(format!("UI {} {}: {}", d.component_id, d.field, d.message));
    }

    let graph = SceneGraph::from_scene(&scene).map_err(|e| format!("graph: {e}"))?;
    report.counts.push(format!("nodes={}", graph.nodes.len()));
    if graph.nodes.is_empty() || graph.nodes.len() != objects {
        report
            .errors
            .push("graph: empty or missing GameObject nodes".into());
    } else {
        totals.graphs += 1;
    }
    let cameras = graph.cameras(&scene).map_err(|e| format!("cameras: {e}"))?;
    report.counts.push(format!("cameras={}", cameras.len()));
    let ids: HashSet<_> = cameras.iter().map(|c| c.component_id).collect();
    if ids.len() != cameras.len() {
        report
            .errors
            .push("cameras: duplicate component links".into());
    }
    for doc in scene.documents() {
        if doc.class_id == 20 && !ids.contains(&doc.file_id) {
            report
                .errors
                .push(format!("cameras: unlinked camera {}", doc.file_id));
        }
    }
    Ok(())
}

fn run(root: &Path, mut out: impl Write) -> io::Result<bool> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::other("expected a regular directory"));
    }
    let mut paths = Vec::new();
    discover(root, &mut paths)?;
    if paths.is_empty() {
        return Err(io::Error::other("no .unity or .prefab files found"));
    }
    paths.sort();
    let index = GuidIndex::scan(root).map_err(|e| io::Error::other(format!("GUID index: {e}")))?;
    let mut scenes = Totals::default();
    let mut prefabs = Totals::default();
    for path in &paths {
        let totals = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("unity"))
        {
            &mut scenes
        } else {
            &mut prefabs
        };
        totals.files += 1;
        let mut report = Report::default();
        if let Err(e) = audit(path, &index, &mut report, totals) {
            report.errors.push(e);
        }
        let status = if report.errors.is_empty() {
            "OK"
        } else {
            totals.failed += 1;
            "FAIL"
        };
        let counts = report.counts.join(" ");
        writeln!(out, "{status} {} {counts}", path.display())?;
        for error in report.errors {
            writeln!(out, "  {error}")?;
        }
    }
    for (kind, t) in [("scenes", &scenes), ("prefabs", &prefabs)] {
        writeln!(
            out,
            "{kind}={} failed={} parsed={} expanded={} graphs={} unclassified_behaviours={}",
            t.files, t.failed, t.parsed, t.expanded, t.graphs, t.unknown
        )?;
    }
    Ok(scenes.failed == 0 && prefabs.failed == 0)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [root] = args.as_slice() else {
        eprintln!("usage: audit_scenes <asset-directory>");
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

    const OBJECT: &str = "--- !u!1 &1
GameObject:
  m_IsActive: 1
  m_Component: [{component: {fileID: 2}}]
--- !u!224 &2
RectTransform:
  m_GameObject: {fileID: 1}
  m_Father: {fileID: 0}
  m_Children: []
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 0, y: 0}
  m_Pivot: {x: 0.5, y: 0.5}
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
";
    const INSTANCE: &str = "--- !u!1001 &9
PrefabInstance:
  m_SourcePrefab: {guid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}
";

    fn fixture(files: &[(&str, &str)]) -> io::Result<(bool, String)> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("audit-scenes-{}-{id}", std::process::id()));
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
    fn expands_before_graph_and_ui() {
        let (ok, log) = fixture(&[
            ("nested/test.UNITY", INSTANCE),
            ("object.prefab", OBJECT),
            (
                "object.prefab.meta",
                "guid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            ("ignore.unity.bak", "invalid"),
        ])
        .unwrap();
        assert!(ok, "{log}");
        assert!(log.contains(
            "expanded=2 game_objects=1 ui_inventory=1 ui_diagnostics=0 nodes=1 cameras=0"
        ));
        assert!(log.contains("scenes=1 failed=0"));
        assert!(log.contains("prefabs=1 failed=0 parsed=1 expanded=1 graphs=1"));
    }

    #[test]
    fn audits_unreferenced_prefabs_by_stage() {
        let (ok, log) = fixture(&[
            ("nested/a.PREFAB", OBJECT),
            ("b.prefab", INSTANCE),
            ("c.prefab", "invalid"),
            ("d.prefab.bak", "invalid"),
        ])
        .unwrap();
        assert!(!ok);
        assert!(
            log.contains("prefabs=3 failed=2 parsed=2 expanded=1 graphs=1"),
            "{log}"
        );
    }

    #[test]
    fn reports_failures_and_continues_in_order() {
        let (ok, log) = fixture(&[
            ("z.unity", OBJECT),
            ("a.unity", "invalid"),
            ("b.unity", INSTANCE),
            ("c.unity", "--- !u!4 &1 stripped\nTransform: {}"),
            ("d.unity", "--- !u!999 &1\nOther: {}"),
            ("e.unity", "--- !u!223 &1\nCanvas: {}"),
            ("f.unity", "--- !u!4 &1\nTransform: {}"),
        ])
        .unwrap();
        assert!(!ok);
        assert!(log.find("a.unity").unwrap() < log.find("z.unity").unwrap());
        for expected in [
            "parse:",
            "unresolved GUID",
            "stripped",
            "unsupported class",
            "UI 1 m_GameObject",
            "graph: transform",
            "scenes=7 failed=6",
        ] {
            assert!(log.contains(expected), "{log}");
        }
    }

    #[test]
    fn catches_invalid_and_unlinked_cameras() {
        let orphan = format!("{OBJECT}--- !u!20 &3\nCamera: {{m_GameObject: {{fileID: 1}}}}");
        let linked = orphan.replace("}]", "}, {component: {fileID: 3}}]");
        let (ok, log) = fixture(&[("a.unity", &orphan), ("b.unity", &linked)]).unwrap();
        assert!(!ok);
        assert!(log.contains("unlinked camera 3"), "{log}");
        assert!(log.contains("camera 3: invalid near clip plane"), "{log}");
    }

    #[test]
    fn rejects_empty_scan_and_broken_index() {
        assert!(fixture(&[]).unwrap_err().to_string().contains("no .unity"));
        let err = fixture(&[("a.unity", OBJECT), ("bad.meta", "invalid")]).unwrap_err();
        assert!(err.to_string().contains("GUID index"));
    }
}
