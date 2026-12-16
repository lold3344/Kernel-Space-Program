use std::path::Path;

use crate::unity;

/// One Unity YAML asset document stream, parsed into its component documents.
pub struct ParsedAsset {
    pub kind: &'static str,
    pub documents: Vec<unity::Document>,
}

/// Parse a Unity YAML asset file (.unity, .prefab, .asset, .anim,
/// .controller, .physicMaterial, .renderTexture, .terrainlayer, .texture2D,
/// .overrideController). The full `unity::parse` pipeline is reused so hex
/// blobs, stripped flags and reference parsing stay identical to scene files —
/// only the classification differs.
pub fn parse_file(path: &Path) -> Result<ParsedAsset, String> {
    let input = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let kind = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "unity" | "scene" => "unity",
        "prefab" => "prefab",
        "asset" => "asset",
        "anim" => "anim",
        "controller" => "controller",
        "physicMaterial" => "physicMaterial",
        "renderTexture" => "renderTexture",
        "terrainlayer" => "terrainlayer",
        "texture2D" => "texture2D",
        "overrideController" => "overrideController",
        other => return Err(format!("unsupported Unity asset extension: {other}")),
    };
    let documents = unity::parse_as(&input, &path.to_string_lossy())?;
    Ok(ParsedAsset { kind, documents })
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_as_rejects_malformed_stream() {
        let result = crate::unity::parse_as("%YAML 1.1\n%TAG !u! broken", "bad");
        assert!(result.is_err());
    }
}
