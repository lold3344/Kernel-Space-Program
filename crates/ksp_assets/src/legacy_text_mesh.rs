//! Serialized data for Unity's built-in 3D TextMesh component.

use crate::{guid::GuidIndex, scene_graph::SceneGraph, unity::Scene};
use yaml_rust2::Yaml;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum TextAnchor {
    UpperLeft = 0,
    UpperCenter = 1,
    UpperRight = 2,
    MiddleLeft = 3,
    MiddleCenter = 4,
    MiddleRight = 5,
    LowerLeft = 6,
    LowerCenter = 7,
    LowerRight = 8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlignment {
    Left = 0,
    Center = 1,
    Right = 2,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyTextMesh {
    pub component_id: i64,
    pub game_object_id: i64,
    pub text: String,
    pub font_file_id: i64,
    pub font_guid: String,
    pub font_size: u32,
    pub character_size: f32,
    pub line_spacing: f32,
    pub anchor: TextAnchor,
    pub alignment: TextAlignment,
    pub color: [f32; 4],
    pub rich_text: bool,
    pub world_matrix: [[f64; 4]; 4],
    pub active_in_hierarchy: bool,
}

#[derive(Debug, Default)]
pub struct LegacyTextMeshes {
    pub components: Vec<LegacyTextMesh>,
}

fn number(data: &Yaml, field: &str, id: i64) -> Result<f64, String> {
    data[field]
        .as_f64()
        .or_else(|| data[field].as_i64().map(|value| value as f64))
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("TextMesh {id}: invalid {field}"))
}

impl LegacyTextMeshes {
    /// Collect class 102 documents and attach their owning Transform snapshot.
    pub fn from_scene(scene: &Scene, graph: &SceneGraph) -> Result<Self, String> {
        let mut output = Self::default();
        for doc in scene.documents().iter().filter(|doc| doc.class_id == 102) {
            let id = doc.file_id;
            let data = &doc.data["TextMesh"];
            let game_object_id = data["m_GameObject"]["fileID"]
                .as_i64()
                .filter(|value| *value != 0)
                .ok_or_else(|| format!("TextMesh {id}: invalid m_GameObject"))?;
            let node = graph
                .nodes
                .iter()
                .find(|node| node.game_object_id == game_object_id)
                .ok_or_else(|| format!("TextMesh {id}: missing GameObject {game_object_id}"))?;
            let text = data["m_Text"]
                .as_str()
                .ok_or_else(|| format!("TextMesh {id}: invalid m_Text"))?
                .to_owned();
            let font = &data["m_Font"];
            let font_file_id = font["fileID"]
                .as_i64()
                .filter(|value| *value != 0)
                .ok_or_else(|| format!("TextMesh {id}: missing or null m_Font"))?;
            let font_guid = font["guid"]
                .as_str()
                .ok_or_else(|| format!("TextMesh {id}: missing m_Font GUID"))?
                .to_owned();
            let font_size = data["m_FontSize"]
                .as_i64()
                .filter(|size| (1..=u32::MAX as i64).contains(size))
                .ok_or_else(|| format!("TextMesh {id}: invalid m_FontSize"))?
                as u32;
            let character_size = number(data, "m_CharacterSize", id)? as f32;
            let line_spacing = number(data, "m_LineSpacing", id)? as f32;
            if !character_size.is_finite()
                || character_size <= 0.0
                || !line_spacing.is_finite()
                || line_spacing <= 0.0
            {
                return Err(format!("TextMesh {id}: invalid character or line size"));
            }
            let anchor = match data["m_Anchor"].as_i64() {
                Some(0) => TextAnchor::UpperLeft,
                Some(1) => TextAnchor::UpperCenter,
                Some(2) => TextAnchor::UpperRight,
                Some(3) => TextAnchor::MiddleLeft,
                Some(4) => TextAnchor::MiddleCenter,
                Some(5) => TextAnchor::MiddleRight,
                Some(6) => TextAnchor::LowerLeft,
                Some(7) => TextAnchor::LowerCenter,
                Some(8) => TextAnchor::LowerRight,
                _ => return Err(format!("TextMesh {id}: invalid m_Anchor")),
            };
            let alignment = match data["m_Alignment"].as_i64() {
                Some(0) => TextAlignment::Left,
                Some(1) => TextAlignment::Center,
                Some(2) => TextAlignment::Right,
                _ => return Err(format!("TextMesh {id}: invalid m_Alignment")),
            };
            let packed = data["m_Color"]["rgba"]
                .as_i64()
                .filter(|value| (0..=u32::MAX as i64).contains(value))
                .ok_or_else(|| format!("TextMesh {id}: invalid m_Color.rgba"))?
                as u32;
            let color = [24, 16, 8, 0].map(|shift| ((packed >> shift) & 255) as f32 / 255.0);
            let rich_text = match data["m_RichText"].as_i64() {
                Some(0) => false,
                Some(1) => true,
                _ => return Err(format!("TextMesh {id}: invalid m_RichText")),
            };
            output.components.push(LegacyTextMesh {
                component_id: id,
                game_object_id,
                text,
                font_file_id,
                font_guid,
                font_size,
                character_size,
                line_spacing,
                anchor,
                alignment,
                color,
                rich_text,
                world_matrix: node.world_matrix,
                active_in_hierarchy: node.active_in_hierarchy,
            });
        }
        Ok(output)
    }

    /// Resolve serialized font references through the scene's asset index.
    pub fn font_paths<'a>(&self, index: &'a GuidIndex) -> Result<Vec<&'a std::path::Path>, String> {
        self.components
            .iter()
            .map(|component| {
                let path = index.resolve(&component.font_guid).ok_or_else(|| {
                    format!(
                        "TextMesh {}: unresolved font GUID {}",
                        component.component_id, component.font_guid
                    )
                })?;
                if !path.is_file() {
                    return Err(format!(
                        "TextMesh {}: missing font file {}",
                        component.component_id,
                        path.display()
                    ));
                }
                Ok(path)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_credits_scene_contains_430_serialized_text_meshes() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let path = root.join("Assets/_Scenes/kspcredits.unity");
        let Ok(source) = std::fs::read_to_string(path) else {
            return;
        };
        let scene = Scene::from_documents(crate::unity::parse(&source).unwrap()).unwrap();
        let graph = SceneGraph::from_scene(&scene).unwrap();
        let text = LegacyTextMeshes::from_scene(&scene, &graph).unwrap();
        assert_eq!(text.components.len(), 430);
        assert!(
            text.components
                .iter()
                .any(|item| item.text == "Beatriz Pineda")
        );
        assert_eq!(
            text.components
                .iter()
                .filter(|item| item.font_size == 99)
                .count(),
            427
        );
        assert_eq!(
            text.components
                .iter()
                .filter(|item| item.font_size == 130)
                .count(),
            3
        );
        assert!(text.components.iter().all(|item| item.character_size > 0.0));
        assert!(text.components.iter().all(|item| item.color == [1.0; 4]));
    }
}
