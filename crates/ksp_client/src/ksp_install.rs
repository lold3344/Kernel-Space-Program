//! Single source of truth for locating the KSP install the client binds
//! against. All paths are resolved through the `KSP_DIR` environment
//! variable; if unset the application reports an error rather than defaulting
//! to a machine-specific location.

use std::path::{Path, PathBuf};

/// Resolves the KSP installation root from `KSP_DIR`, or returns an error
/// with a clear diagnostic when that variable is absent.
pub fn ksp_dir() -> Result<PathBuf, String> {
    std::env::var("KSP_DIR")
        .map(PathBuf::from)
        .map_err(|_| {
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

/// Resolves the `Assembly-CSharp.dll` to bind scenes against. Uses `KSP_DIR`
/// first; if `KSP_DIR/Managed` contains the assembly that is preferred.
/// Falls back to the Steam install path resolved via `STEAM_DIR` or a
/// platform-standard discovery, but only when the KSP_DIR path was unavailable
/// AND a Steam install exists at the discovered location.
/// Returns an error only when neither provides the assembly.
pub fn managed_assembly() -> Result<PathBuf, String> {
    let ksp = ksp_dir().ok();
    let candidates = ksp
        .iter()
        .flat_map(|root| {
            [
                root.join("AuxiliaryFiles/GameAssemblies/Assembly-CSharp.dll"),
                root.join("KSP_x64_Data/Managed/Assembly-CSharp.dll"),
                root.join("Managed/Assembly-CSharp.dll"),
            ]
        })
        .chain(find_steam_assembly())
        .collect::<Vec<_>>();

    for path in &candidates {
        if path.is_file() {
            return Ok(path.clone());
        }
    }
    Err(format!(
        "Assembly-CSharp.dll not found (tried {} locations). \
         Set KSP_DIR to the root of the KSP export.",
        candidates.len()
    ))
}

/// Attempt to locate a Steam install of KSP via `STEAM_DIR` or standard
/// Windows registry / steam registry, returning the managed assembly path.
fn find_steam_assembly() -> Option<PathBuf> {
    let steam_root = std::env::var("STEAM_DIR")
        .map(PathBuf::from)
        .ok()
        .or_else(discover_steam_prefix)?;

    let dll = steam_root.join("steamapps/common/Kerbal Space Program/KSP_x64_Data/Managed/Assembly-CSharp.dll");
    if dll.is_file() {
        Some(dll)
    } else {
        None
    }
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
        let path = line.split_whitespace().last()?.trim();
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
    let ksp = ksp_dir()?;
    let candidates = [
        ksp.join("AuxiliaryFiles/GameAssemblies/Assembly-CSharp.dll"),
        ksp.join("KSP_x64_Data/Managed/Assembly-CSharp.dll"),
        ksp.join("Managed/Assembly-CSharp.dll"),
    ];
    if candidates.iter().any(|p| p.is_file()) {
        Ok(ksp.to_string_lossy().into_owned())
    } else {
        find_steam_assembly()
            .and_then(|p| p.ancestors().nth(5).map(|p| p.to_path_buf()))
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or_else(|| "No KSP install found; set KSP_DIR".into())
    }
}
