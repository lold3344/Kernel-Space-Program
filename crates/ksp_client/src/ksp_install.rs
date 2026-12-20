//! Single source of truth for locating the KSP install the client binds
//! against. Scenes and prefabs come from the AssetRipper export
//! (`C:/MGames/In Development/Kerbal Space Program/Assets`), while the managed
//! assembly must come from the *same* install so GUIDs, type layouts and
//! method tokens line up. The Steam copy is only a fallback.

use std::path::{Path, PathBuf};

/// AssetRipper export root — the authoritative copy for scenes/assets.
pub const EXPORT_ROOT: &str = "C:/MGames/In Development/Kerbal Space Program";
/// Steam install — fallback for the managed assembly if the export has none.
pub const STEAM_ROOT: &str = "C:/Steam/steamapps/common/Kerbal Space Program";

/// The Assets folder of the export (scenes, prefabs, textures).
#[allow(dead_code)]
pub fn assets_root() -> PathBuf {
    Path::new(EXPORT_ROOT).join("Assets")
}

/// Resolve the `Assembly-CSharp.dll` to bind scenes against. Prefer the copy
/// inside the AssetRipper export (matches the exported scenes exactly); fall
/// back to the Steam install. Returns an error only when neither exists.
pub fn managed_assembly() -> Result<PathBuf, String> {
    let candidates = [
        // AssetRipper "Unity project" export layout (current export).
        Path::new(EXPORT_ROOT)
            .join("AuxiliaryFiles/GameAssemblies/Assembly-CSharp.dll"),
        Path::new(EXPORT_ROOT)
            .join("KSP_x64_Data/Managed/Assembly-CSharp.dll"),
        Path::new(EXPORT_ROOT)
            .join("Managed/Assembly-CSharp.dll"),
        Path::new(STEAM_ROOT).join("KSP_x64_Data/Managed/Assembly-CSharp.dll"),
    ];
    for path in &candidates {
        if path.is_file() {
            return Ok(path.clone());
        }
    }
    Err(format!(
        "Assembly-CSharp.dll not found in export or Steam install (tried {} locations)",
        candidates.len()
    ))
}

/// The app root reported to `KSPUtil.ApplicationRootPath`, matching whichever
/// install the assembly came from.
pub fn app_root() -> String {
    let export_has_assembly = [
        "AuxiliaryFiles/GameAssemblies/Assembly-CSharp.dll",
        "KSP_x64_Data/Managed/Assembly-CSharp.dll",
        "Managed/Assembly-CSharp.dll",
    ]
    .iter()
    .any(|rel| Path::new(EXPORT_ROOT).join(rel).is_file());
    if export_has_assembly {
        EXPORT_ROOT.to_string()
    } else {
        STEAM_ROOT.to_string()
    }
}
