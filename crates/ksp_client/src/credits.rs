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
    let alignment = match text.alignment {
        TextAlignment::Left => 0.0,
        TextAlignment::Center => 0.5,
        TextAlignment::Right => 1.0,
    };
    for (line_number, line) in text.text.split('\n').enumerate() {
        let start = result.len();
        let baseline = -(line_number as f32) * px * text.line_spacing;
        let mut pen = 0.0;
        let mut previous = None;
        for key in line.chars().filter(|&key| key != '\r') {
            if key == '\t' {
                pen += font.metrics(' ', px).advance_width * 4.0;
                previous = None;
                continue;
            }
            if let Some(old) = previous {
                pen += font.horizontal_kern(old, key, px).unwrap_or(0.0);
            }
            let metrics = font.metrics(key, px);
            if metrics.width > 0 && metrics.height > 0 {
                result.push(Glyph {
                    key,
                    x: pen + metrics.xmin as f32,
                    y: baseline + metrics.ymin as f32,
                    metrics,
                });
            }
            pen += metrics.advance_width;
            previous = Some(key);
        }
        for glyph in &mut result[start..] {
            glyph.x -= pen * alignment;
        }
    }
    result
}

fn bounds(glyphs: &[Glyph]) -> (f32, f32, f32, f32) {
    let Some(first) = glyphs.first() else {
        return (0.0, 0.0, 0.0, 0.0);
    };
    let (mut left, mut right) = (first.x, first.x);
    let (mut bottom, mut top) = (first.y, first.y);
    for glyph in glyphs {
        left = left.min(glyph.x);
        right = right.max(glyph.x + glyph.metrics.width as f32);
        bottom = bottom.min(glyph.y);
        top = top.max(glyph.y + glyph.metrics.height as f32);
    }
    (left, right, bottom, top)
}

fn rasterize(
    item: &LegacyTextMesh,
    font: &Font,
) -> Result<(Vec<Vertex>, Vec<u32>, Texture), String> {
    let px = item.font_size as f32;
    let glyphs = layout(item, font);
    let (left, right, bottom, top) = bounds(&glyphs);
    // Anchoring moves the whole mesh in local space, never the pixels in its texture.
    use TextAnchor::*;
    let anchor_x = match item.anchor {
        UpperLeft | MiddleLeft | LowerLeft => left,
        UpperCenter | MiddleCenter | LowerCenter => (left + right) * 0.5,
        UpperRight | MiddleRight | LowerRight => right,
    };
    let anchor_y = match item.anchor {
        UpperLeft | UpperCenter | UpperRight => top,
        MiddleLeft | MiddleCenter | MiddleRight => (bottom + top) * 0.5,
        LowerLeft | LowerCenter | LowerRight => bottom,
    };
    // Legacy TextMesh uses ten font pixels per local unit at characterSize 1.
    // The glyph metrics already include fontSize; normalizing it away shrinks large fonts.
    let scale = item.character_size * 0.1;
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
        let origin_x = (glyph.x - left).round() as usize;
        let origin_y = (top - glyph.y - metrics.height as f32).round() as usize;
        for row in 0..metrics.height {
            for col in 0..metrics.width {
                let dst = ((origin_y + row) * width as usize + origin_x + col) * 4;
                let coverage = bitmap[row * metrics.width + col].max(rgba[dst + 3]);
                rgba[dst..dst + 4].copy_from_slice(&[255, 255, 255, coverage]);
            }
        }
        let u0 = origin_x as f32 / width as f32;
        let u1 = (origin_x + metrics.width) as f32 / width as f32;
        let v0 = (origin_y + metrics.height) as f32 / height as f32;
        let v1 = origin_y as f32 / height as f32;
        let x0 = (glyph.x - anchor_x) * scale;
        let x1 = x0 + metrics.width as f32 * scale;
        let y0 = (glyph.y - anchor_y) * scale;
        let y1 = y0 + metrics.height as f32 * scale;
        let base = vertices.len() as u32;
        vertices.extend([
            Vertex {
                pos: [x0, y0, 0.0],
                uv: [u0, v0],
            },
            Vertex {
                pos: [x1, y0, 0.0],
                uv: [u1, v0],
            },
            Vertex {
                pos: [x1, y1, 0.0],
                uv: [u1, v1],
            },
            Vertex {
                pos: [x0, y1, 0.0],
                uv: [u0, v1],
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
#[allow(dead_code)]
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

    fn test_font() -> Option<Font> {
        let path = ksp_assets::install_root()?.join("Assets/Font/calibri.ttf");
        path.is_file().then(|| load_font(&path).unwrap())
    }

    fn test_mesh(text: &str) -> LegacyTextMesh {
        LegacyTextMesh {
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
        }
    }

    #[test]
    fn anchors_translate_the_quad_without_clipping_the_bitmap() {
        let Some(font) = test_font() else { return };
        let mut item = test_mesh("j");
        item.alignment = TextAlignment::Center;
        let px = item.font_size as f32;
        let (metrics, bitmap) = font.rasterize('j', px);
        assert!(bitmap.iter().any(|&alpha| alpha > 0));
        use TextAnchor::*;
        for (anchor, x, y) in [
            (UpperLeft, 0.0, -1.0),
            (UpperCenter, -0.5, -1.0),
            (UpperRight, -1.0, -1.0),
            (MiddleLeft, 0.0, -0.5),
            (MiddleCenter, -0.5, -0.5),
            (MiddleRight, -1.0, -0.5),
            (LowerLeft, 0.0, 0.0),
            (LowerCenter, -0.5, 0.0),
            (LowerRight, -1.0, 0.0),
        ] {
            item.anchor = anchor;
            let (quad, _, texture) = rasterize(&item, &font).unwrap();
            let alpha: Vec<_> = texture.rgba.chunks_exact(4).map(|p| p[3]).collect();
            assert_eq!(alpha, bitmap, "{anchor:?}");
            assert_eq!(quad[0].uv, [0.0, 1.0]);
            assert_eq!(quad[2].uv, [1.0, 0.0]);
            assert_eq!(
                quad[0].pos,
                [
                    x * metrics.width as f32 * 0.1,
                    y * metrics.height as f32 * 0.1,
                    0.0
                ]
            );
        }
    }

    #[test]
    fn unequal_lines_align_independently_of_the_block_anchor() {
        let Some(font) = test_font() else { return };
        let mut item = test_mesh("MMM\r\nM");
        item.anchor = TextAnchor::UpperRight;
        item.line_spacing = 1.25;
        for (alignment, fraction) in [
            (TextAlignment::Left, 0.0),
            (TextAlignment::Center, 0.5),
            (TextAlignment::Right, 1.0),
        ] {
            item.alignment = alignment;
            let (vertices, _, texture) = rasterize(&item, &font).unwrap();
            assert_eq!(vertices.len(), 16);
            let first = vertices[0].pos;
            let last = vertices[8].pos;
            let short = vertices[12].pos;
            assert!((short[0] - (first[0] + fraction * (last[0] - first[0]))).abs() < 1e-5);
            let line_height = item.line_spacing * item.font_size as f32 / 10.;
            assert!((first[1] - short[1] - line_height).abs() < 1e-5);
            let expected = ((short[0] - first[0]) * 10.).round();
            assert!((vertices[12].uv[0] * texture.width as f32 - expected).abs() < 1e-5);
        }
    }

    fn assert_top_down_glyph_uvs(text: &str) {
        let Some(font) = test_font() else { return };
        let item = test_mesh(text);
        let glyphs = layout(&item, &font);
        let (_, _, _, top) = bounds(&glyphs);
        let (vertices, _, texture) = rasterize(&item, &font).unwrap();
        assert!(!vertices.is_empty());
        for (quad, glyph) in vertices.chunks_exact(4).zip(glyphs) {
            let metrics = glyph.metrics;
            let row = (top - glyph.y - metrics.height as f32).round();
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
