//! CPU render data for Unity's legacy 3D TextMesh components.
//!
//! Each output keeps its original scene transform and serialized text styling.
//! The coordinator can append each texture and geometry to its render resource
//! list and issue a transparent draw using `world_matrix` and `color`.

use fontdue::{Font, FontSettings};
use ksp_assets::{
    guid::GuidIndex,
    legacy_text_mesh::{LegacyTextMesh, LegacyTextMeshes, TextAlignment, TextAnchor},
    scene_graph::SceneGraph,
    texture::Texture,
    unity::Scene,
};
use ksp_render::scene::Vertex;
use std::{collections::HashMap, path::Path};

#[derive(Debug)]
pub struct CreditsTextDraw {
    pub component_id: i64,
    pub game_object_id: i64,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub texture: Texture,
    pub world_matrix: [[f64; 4]; 4],
    pub color: [f32; 4],
    pub transparent: bool,
}

#[derive(Debug, Default)]
pub struct CreditsScene {
    pub draws: Vec<CreditsTextDraw>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Copy)]
struct Glyph {
    key: char,
    x: f32,
    y: f32,
    metrics: fontdue::Metrics,
}

fn layout(text: &LegacyTextMesh, font: &Font) -> Vec<Glyph> {
    let px = text.font_size as f32;
    let mut result = Vec::new();
    let mut x = 0.0;
    let mut y = 0.0;
    let mut previous = None;
    for key in text.text.chars() {
        if key == '\n' {
            x = 0.0;
            y -= px * text.line_spacing;
            previous = None;
            continue;
        }
        if key == '\r' {
            continue;
        }
        if key == '\t' {
            x += font.metrics(' ', px).advance_width * 4.0;
            previous = None;
            continue;
        }
        if let Some(old) = previous {
            x += font.horizontal_kern(old, key, px).unwrap_or(0.0);
        }
        let metrics = font.metrics(key, px);
        result.push(Glyph { key, x, y, metrics });
        x += metrics.advance_width;
        previous = Some(key);
    }
    result
}

fn bounds(
    glyphs: &[Glyph],
    font: &Font,
    px: f32,
    anchor: TextAnchor,
    alignment: TextAlignment,
) -> (f32, f32, f32, f32) {
    let mut min_x = 0.0f32;
    let mut max_x = 0.0f32;
    let mut min_y = 0.0f32;
    let mut max_y = font.metrics('M', px).height as f32;
    let mut line_x = 0.0f32;
    for glyph in glyphs {
        if glyph.key == '\n' {
            continue;
        }
        min_x = min_x.min(glyph.x + glyph.metrics.xmin as f32);
        max_x = max_x.max(glyph.x + glyph.metrics.xmin as f32 + glyph.metrics.width as f32);
        min_y = min_y.min(glyph.y + glyph.metrics.ymin as f32);
        max_y = max_y.max(glyph.y + glyph.metrics.ymin as f32 + glyph.metrics.height as f32);
        line_x = line_x.max(glyph.x + glyph.metrics.advance_width);
    }
    let align_shift = match alignment {
        TextAlignment::Left => 0.0,
        TextAlignment::Center => -line_x * 0.5,
        TextAlignment::Right => -line_x,
    };
    min_x += align_shift;
    max_x += align_shift;
    let (shift_x, shift_y) = match anchor {
        TextAnchor::UpperLeft => (0.0, -max_y),
        TextAnchor::UpperCenter => (-(max_x + min_x) * 0.5, -max_y),
        TextAnchor::UpperRight => (-max_x, -max_y),
        TextAnchor::MiddleLeft => (0.0, -(max_y + min_y) * 0.5),
        TextAnchor::MiddleCenter => (-(max_x + min_x) * 0.5, -(max_y + min_y) * 0.5),
        TextAnchor::MiddleRight => (-max_x, -(max_y + min_y) * 0.5),
        TextAnchor::LowerLeft => (0.0, -min_y),
        TextAnchor::LowerCenter => (-(max_x + min_x) * 0.5, -min_y),
        TextAnchor::LowerRight => (-max_x, -min_y),
    };
    (
        min_x + shift_x,
        max_x + shift_x,
        min_y + shift_y,
        max_y + shift_y,
    )
}

fn rasterize(
    item: &LegacyTextMesh,
    font: &Font,
) -> Result<(Vec<Vertex>, Vec<u32>, Texture), String> {
    let px = item.font_size as f32;
    let glyphs = layout(item, font);
    let (left, right, bottom, top) = bounds(&glyphs, font, px, item.anchor, item.alignment);
    let scale = item.character_size / px;
    let width = ((right - left).ceil() as u32).max(1);
    let height = ((top - bottom).ceil() as u32).max(1);
    if width > 16384 || height > 16384 {
        return Err(format!(
            "TextMesh {}: raster dimensions exceed limit",
            item.component_id
        ));
    }
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for glyph in glyphs {
        let (metrics, bitmap) = font.rasterize(glyph.key, px);
        if metrics.width == 0 || metrics.height == 0 {
            continue;
        }
        let origin_x = (glyph.x + metrics.xmin as f32 - left).round() as i32;
        let origin_y = (top - glyph.y - metrics.ymin as f32 - metrics.height as f32).round() as i32;
        for row in 0..metrics.height {
            for col in 0..metrics.width {
                let x = origin_x + col as i32;
                let y = origin_y + row as i32;
                if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                    continue;
                }
                let dst = (y as usize * width as usize + x as usize) * 4;
                let coverage = bitmap[row * metrics.width + col];
                rgba[dst..dst + 4].copy_from_slice(&[255, 255, 255, coverage]);
            }
        }
        let align_shift = match item.alignment {
            TextAlignment::Left => 0.0,
            TextAlignment::Center => -(right - left) * 0.5,
            TextAlignment::Right => -(right - left),
        };
        let x0 = (glyph.x + metrics.xmin as f32 + align_shift) * scale;
        let x1 = x0 + metrics.width as f32 * scale;
        let y0 = (glyph.y + metrics.ymin as f32 - bottom) * scale;
        let y1 = y0 + metrics.height as f32 * scale;
        let base = vertices.len() as u32;
        vertices.extend([
            Vertex {
                pos: [x0, y0, 0.0],
                uv: [
                    origin_x as f32 / width as f32,
                    (origin_y + metrics.height as i32) as f32 / height as f32,
                ],
            },
            Vertex {
                pos: [x1, y0, 0.0],
                uv: [
                    (origin_x + metrics.width as i32) as f32 / width as f32,
                    (origin_y + metrics.height as i32) as f32 / height as f32,
                ],
            },
            Vertex {
                pos: [x1, y1, 0.0],
                uv: [
                    (origin_x + metrics.width as i32) as f32 / width as f32,
                    origin_y as f32 / height as f32,
                ],
            },
            Vertex {
                pos: [x0, y1, 0.0],
                uv: [
                    origin_x as f32 / width as f32,
                    origin_y as f32 / height as f32,
                ],
            },
        ]);
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Ok((
        vertices,
        indices,
        Texture {
            width,
            height,
            rgba,
            srgb: false,
        },
    ))
}

fn load_font(path: &Path) -> Result<Font, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Font::from_bytes(bytes, FontSettings::default())
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Load and rasterize the original KSP credits scene using its serialized TextMesh
/// components and font assets for the client's scene transition loop.
pub fn load_original(assets_root: &Path) -> Result<CreditsScene, String> {
    let scene_path = assets_root.join("_Scenes/kspcredits.unity");
    let source = std::fs::read_to_string(&scene_path)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let scene = Scene::from_documents(
        ksp_assets::unity::parse_as(&source, "kspcredits.unity")
            .map_err(|error| format!("{}: {error}", scene_path.display()))?,
    )
    .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let graph = SceneGraph::from_scene(&scene)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let index = GuidIndex::scan(assets_root)
        .map_err(|error| format!("{}: {error}", assets_root.display()))?;
    load(&scene, &graph, &index)
}

/// Parse original scene TextMesh documents, resolve their serialized font GUIDs,
/// and create one textured transparent geometry draw per active component.
pub fn load(scene: &Scene, graph: &SceneGraph, index: &GuidIndex) -> Result<CreditsScene, String> {
    let components = LegacyTextMeshes::from_scene(scene, graph)?;
    let mut fonts = HashMap::<String, Font>::new();
    let mut output = CreditsScene::default();
    for item in &components.components {
        if !item.active_in_hierarchy {
            continue;
        }
        let path = index.resolve(&item.font_guid).ok_or_else(|| {
            format!(
                "TextMesh {}: unresolved font GUID {}",
                item.component_id, item.font_guid
            )
        })?;
        let font = if let Some(font) = fonts.get(&item.font_guid) {
            font
        } else {
            fonts.insert(item.font_guid.clone(), load_font(path)?);
            fonts.get(&item.font_guid).expect("font inserted")
        };
        let (vertices, indices, texture) = rasterize(item, font)?;
        if !indices.is_empty() {
            output.draws.push(CreditsTextDraw {
                component_id: item.component_id,
                game_object_id: item.game_object_id,
                vertices,
                indices,
                texture,
                world_matrix: item.world_matrix,
                color: item.color,
                transparent: true,
            });
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_top_down_glyph_uvs(text: &str) {
        let Some(root) = ksp_assets::install_root() else {
            return;
        };
        let path = root.join("Assets/Font/calibri.ttf");
        if !path.is_file() {
            return;
        }
        let font = load_font(&path).unwrap();
        let item = LegacyTextMesh {
            component_id: 1,
            game_object_id: 2,
            text: text.into(),
            font_file_id: 1,
            font_guid: String::new(),
            font_size: 32,
            character_size: 1.0,
            line_spacing: 1.0,
            anchor: TextAnchor::LowerLeft,
            alignment: TextAlignment::Left,
            color: [1.0; 4],
            rich_text: false,
            world_matrix: ksp_assets::scene_graph::matrix(
                [3.0, 4.0, 5.0],
                [0.0, 0.0, 0.0, 1.0],
                [1.0; 3],
            ),
            active_in_hierarchy: true,
        };
        let glyphs = layout(&item, &font);
        let (_, _, _, top) = bounds(
            &glyphs,
            &font,
            item.font_size as f32,
            item.anchor,
            item.alignment,
        );
        let (vertices, _, texture) = rasterize(&item, &font).unwrap();
        let visible = glyphs
            .iter()
            .filter(|glyph| glyph.metrics.width > 0 && glyph.metrics.height > 0);
        assert!(!vertices.is_empty());
        for (quad, glyph) in vertices.chunks_exact(4).zip(visible) {
            let metrics = glyph.metrics;
            let row = (top - glyph.y - metrics.ymin as f32 - metrics.height as f32).round();
            let top_v = row / texture.height as f32;
            let bottom_v = (row + metrics.height as f32) / texture.height as f32;
            assert_eq!(quad[0].uv[1], bottom_v);
            assert_eq!(quad[1].uv[1], bottom_v);
            assert_eq!(quad[2].uv[1], top_v);
            assert_eq!(quad[3].uv[1], top_v);
            assert!(quad[2].pos[1] > quad[0].pos[1]);
            assert!(quad[2].uv[1] < quad[0].uv[1]);
        }
    }

    #[test]
    fn unequal_height_glyphs_sample_their_own_top_down_rows() {
        assert_top_down_glyph_uvs("Fg");
    }

    #[test]
    fn multiline_glyphs_do_not_reflect_their_atlas_regions() {
        assert_top_down_glyph_uvs("Fg\njq");
    }
}
