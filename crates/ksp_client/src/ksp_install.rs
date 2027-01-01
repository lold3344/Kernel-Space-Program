//! Single source of truth for locating the KSP install the client binds
//! against. All paths are resolved through the `KSP_DIR` environment
//! variable; if unset the application reports an error rather than defaulting
//! to a machine-specific location.

use std::path::{Path, PathBuf};

/// Resolves the KSP installation root from `KSP_DIR`, or returns an error
/// with a clear diagnostic when that variable is absent.
pub fn ksp_dir() -> Result<PathBuf, String> {
    std::env::var("KSP_DIR").map(PathBuf::from).map_err(|_| {
        "KSP_DIR environment variable is not set. \
             Point it at the root of the Kerbal Space Program export \
             (the directory that contains the Assets folder)."
            .to_string()
    })
}

/// The Assets folder of the resolved KSP export.
#[allow(dead_code)]
pub fn assets_root() -> Result<PathBuf, String> {
    Ok(ksp_dir()?.join("Assets"))
}

fn ksp_assembly_candidates(root: &Path) -> [PathBuf; 3] {
    [
        root.join("AuxiliaryFiles/GameAssemblies/Assembly-CSharp.dll"),
        root.join("KSP_x64_Data/Managed/Assembly-CSharp.dll"),
        root.join("Managed/Assembly-CSharp.dll"),
    ]
}

fn steam_game(steam_root: &Path) -> PathBuf {
    steam_root.join("steamapps/common/Kerbal Space Program")
}

fn steam_assembly(steam_root: &Path) -> PathBuf {
    steam_game(steam_root).join("KSP_x64_Data/Managed/Assembly-CSharp.dll")
}

pub fn saves_root() -> Option<PathBuf> {
    std::env::var_os("KSP_SAVES_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            ksp_dir()
                .ok()
                .map(|p| p.join("saves"))
                .filter(|p| p.is_dir())
        })
        .or_else(|| steam_prefix().map(|p| steam_game(&p).join("saves")))
}

fn first_existing_assembly(
    ksp_root: Option<&Path>,
    steam_dll: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let candidates = ksp_root
        .into_iter()
        .flat_map(ksp_assembly_candidates)
        .chain(steam_dll)
        .collect::<Vec<_>>();

    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .ok_or_else(|| {
            format!(
                "Assembly-CSharp.dll not found (tried {} locations). \
                 Set KSP_DIR to the root of the KSP export.",
                candidates.len()
            )
        })
}

/// Resolves the `Assembly-CSharp.dll` to bind scenes against. Uses `KSP_DIR`
/// first, then the Steam install path resolved via `STEAM_DIR` or platform
/// discovery.
pub fn managed_assembly() -> Result<PathBuf, String> {
    let ksp = ksp_dir().ok();
    let steam = find_steam_assembly();
    first_existing_assembly(ksp.as_deref(), steam)
}

/// Attempt to locate a Steam install of KSP via `STEAM_DIR` or standard
/// Windows registry / steam registry, returning the managed assembly path.
fn find_steam_assembly() -> Option<PathBuf> {
    let steam_root = steam_prefix()?;

    let dll = steam_assembly(&steam_root);
    if dll.is_file() { Some(dll) } else { None }
}

fn steam_prefix() -> Option<PathBuf> {
    std::env::var_os("STEAM_DIR")
        .map(PathBuf::from)
        .or_else(discover_steam_prefix)
}

/// Discover the Steam install prefix on Windows via the registry.
fn discover_steam_prefix() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::process::Command;
        let out = Command::new("reg")
            .args([
                "query",
                "HKLM\\SOFTWARE\\WOW6432Node\\Valve\\Steam",
                "/v",
                "InstallPath",
            ])
            .output()
            .ok()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout.lines().find(|l| l.contains("InstallPath"))?;
        let path = line.split_once("REG_SZ")?.1.trim();
        if !path.is_empty() && Path::new(path).is_dir() {
            return Some(PathBuf::from(path));
        }
        None
    }
    #[cfg(not(windows))]
    None
}

/// The application root path reported to `KSPUtil.ApplicationRootPath`.
/// Returns the path from which the managed assembly was loaded.
pub fn app_root() -> Result<String, String> {
    let ksp = ksp_dir().ok();
    app_root_from_paths(ksp.as_deref(), find_steam_assembly())
}

fn app_root_from_paths(ksp: Option<&Path>, steam_dll: Option<PathBuf>) -> Result<String, String> {
    if let Some(ksp) = ksp.filter(|root| ksp_assembly_candidates(root).iter().any(|p| p.is_file()))
    {
        Ok(ksp.to_string_lossy().into_owned())
    } else {
        steam_dll
            .and_then(|p| p.ancestors().nth(3).map(Path::to_path_buf))
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or_else(|| "No KSP install found; set KSP_DIR".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("ksp-install-tests-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn assembly(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, []).unwrap();
            path
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn ksp_root_assembly_has_priority_over_steam() {
        let ksp = TempRoot::new();
        let steam = TempRoot::new();
        let expected = ksp.assembly("Managed/Assembly-CSharp.dll");
        steam.assembly(
            "steamapps/common/Kerbal Space Program/KSP_x64_Data/Managed/Assembly-CSharp.dll",
        );

        let resolved =
            first_existing_assembly(Some(&ksp.0), Some(steam_assembly(&steam.0))).unwrap();
        assert_eq!(resolved, expected);
    }

    #[test]
    fn resolves_each_supported_ksp_layout() {
        for layout in [
            "AuxiliaryFiles/GameAssemblies/Assembly-CSharp.dll",
            "KSP_x64_Data/Managed/Assembly-CSharp.dll",
            "Managed/Assembly-CSharp.dll",
        ] {
            let ksp = TempRoot::new();
            let expected = ksp.assembly(layout);
            assert_eq!(
                first_existing_assembly(Some(&ksp.0), None).unwrap(),
                expected
            );
            assert_eq!(
                app_root_from_paths(Some(&ksp.0), None).unwrap(),
                ksp.0.to_string_lossy()
            );
        }
    }

    #[test]
    fn resolves_steam_layout_when_ksp_layout_is_absent() {
        let ksp = TempRoot::new();
        let steam = TempRoot::new();
        let expected = steam.assembly(
            "steamapps/common/Kerbal Space Program/KSP_x64_Data/Managed/Assembly-CSharp.dll",
        );

        assert_eq!(
            first_existing_assembly(Some(&ksp.0), Some(expected.clone())).unwrap(),
            expected
        );
        assert_eq!(
            app_root_from_paths(Some(&ksp.0), Some(expected.clone())).unwrap(),
            expected.ancestors().nth(3).unwrap().to_string_lossy()
        );
    }

    #[test]
    fn resolves_steam_app_root_without_ksp_dir() {
        let steam = TempRoot::new();
        let assembly = steam.assembly(
            "steamapps/common/Kerbal Space Program/KSP_x64_Data/Managed/Assembly-CSharp.dll",
        );

        assert_eq!(
            app_root_from_paths(None, Some(assembly.clone())).unwrap(),
            assembly.ancestors().nth(3).unwrap().to_string_lossy()
        );
    }

    #[test]
    fn missing_assembly_error_reports_candidates_and_configuration() {
        let ksp = TempRoot::new();
        let error = first_existing_assembly(Some(&ksp.0), None).unwrap_err();
        assert!(error.contains("Assembly-CSharp.dll not found"));
        assert!(error.contains("tried 3 locations"));
        assert!(error.contains("Set KSP_DIR"));
    }
}
