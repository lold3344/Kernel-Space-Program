//! World-space legacy TMP geometry from an external, recovered game-data manifest.
//!
//! No font, atlas, localization, or label strings are bundled here. `path` names
//! the recovery JSON; its sibling PNG must be UnityPy's default (`flip = true`)
//! export. Legacy TMP glyph `y` is top-origin: SaveGlyphVertexInfo converts it
//! to Unity UVs, and converting those UVs to PNG rows cancels that flip.
//!
//! This is a limited CPU SDF coverage bake, not the TMP distance-field shader.
//! Perspective-dependent antialiasing, lighting, outlines, underlay, rich text,
//! auto sizing and automatic wrapping are not emulated. Unsupported layout is
//! diagnosed rather than replaced with GameObject names or another font.

use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::Arc,
};

use ksp_assets::{
    scene_graph::{Node, SceneGraph},
    texture::{Texture, decode_png},
    unity::Scene,
};
use ksp_render::scene::Vertex;
use yaml_rust2::{Yaml, YamlLoader};

use crate::prepare::PreparedDraw;

#[derive(Default)]
pub struct TmpScene {
    pub draws: Vec<PreparedDraw>,
    /// Indices in `draws` are local to this vector; offset them when appending.
    pub textures: Vec<Texture>,
    pub diagnostics: Vec<String>,
}

/// Atlas-distance thresholds, before material face dilation / normal weight.
/// The fixed transition cannot reproduce TMP's screen-space derivative filter.
#[derive(Clone, Copy, Debug)]
pub struct SdfOptions {
    pub edge_min: f64,
    pub edge_max: f64,
    pub face_dilate_override: Option<f64>,
}

impl Default for SdfOptions {
    fn default() -> Self {
        Self {
            edge_min: 0.45,
            edge_max: 0.55,
            face_dilate_override: None,
        }
    }
}

pub fn read(path: &Path) -> Result<Yaml, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = parse(&text)?;
    if root["schemaVersion"].as_i64() != Some(1) {
        return Err("TMP: unsupported recovery schema (expected schemaVersion 1)".into());
    }
    Ok(root)
}

pub fn load(
    path: &Path,
    root: &Yaml,
    scene: &Scene,
    graph: &SceneGraph,
    options: SdfOptions,
) -> Result<TmpScene, String> {
    if !options.edge_min.is_finite()
        || !options.edge_max.is_finite()
        || options.edge_min >= options.edge_max
        || options.face_dilate_override.is_some_and(|v| !v.is_finite())
    {
        return Err("TMP: invalid SDF bake options".into());
    }
    let font = Font::read(&root["fontAsset"])?;
    let atlas_path = path.with_file_name("JD-LCD_rounded_SDF_Atlas.png");
    let atlas = decode_png(
        &std::fs::read(&atlas_path).map_err(|e| format!("{}: {e}", atlas_path.display()))?,
    )
    .map_err(|e| format!("{}: {e}", atlas_path.display()))?;
    if f64::from(atlas.width) != font.atlas[0] || f64::from(atlas.height) != font.atlas[1] {
        return Err("TMP: recovered font dimensions do not match the atlas PNG".into());
    }
    build(root, scene, graph, &font, &atlas, options)
}

fn parse(text: &str) -> Result<Yaml, String> {
    let mut documents = YamlLoader::load_from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("TMP recovery JSON: {e}"))?;
    if documents.len() != 1 || documents[0].as_hash().is_none() {
        return Err("TMP recovery JSON: expected one object".into());
    }
    Ok(documents.remove(0))
}

fn number(value: &Yaml) -> Option<f64> {
    value
        .as_i64()
        .map(|v| v as f64)
        .or_else(|| value.as_f64())
        .filter(|v| v.is_finite())
}

pub(crate) fn scalar(data: &Yaml, key: &str) -> Result<f64, String> {
    number(&data[key]).ok_or_else(|| format!("missing or invalid {key}"))
}

fn flag(value: &Yaml) -> Option<bool> {
    value.as_bool().or_else(|| match value.as_i64() {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    })
}

fn reference(value: &Yaml) -> Option<i64> {
    value["m_PathID"]
        .as_i64()
        .or_else(|| value["fileID"].as_i64())
        .filter(|&id| id != 0)
}

pub(crate) fn array<'a>(data: &'a Yaml, key: &str) -> Result<&'a [Yaml], String> {
    data[key]
        .as_vec()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("TMP: missing {key} array"))
}

#[derive(Clone, Copy, Debug)]
struct Glyph {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    x_offset: f64,
    y_offset: f64,
    advance: f64,
    scale: f64,
}

#[derive(Clone, Copy, Default)]
struct Adjustment {
    x: f64,
    y: f64,
    advance: f64,
}

impl Adjustment {
    fn read(data: &Yaml) -> Result<Self, String> {
        Ok(Self {
            x: scalar(data, "xPlacement")?,
            y: scalar(data, "yPlacement")?,
            advance: scalar(data, "xAdvance")?,
        })
    }

    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
            advance: self.advance + other.advance,
        }
    }
}

struct Font {
    id: i64,
    point_size: f64,
    scale: f64,
    baseline: f64,
    ascender: f64,
    descender: f64,
    line_height: f64,
    spacing: f64,
    normal_style: f64,
    atlas: [f64; 2],
    glyphs: HashMap<char, Glyph>,
    pairs: HashMap<(char, char), (Adjustment, Adjustment)>,
}

impl Font {
    fn read(asset: &Yaml) -> Result<Self, String> {
        let data = &asset["data"];
        let face = &data["m_fontInfo"];
        let mut font = Self {
            id: asset["pathID"].as_i64().ok_or("TMP: font pathID missing")?,
            point_size: scalar(face, "PointSize")?,
            scale: scalar(face, "Scale")?,
            baseline: scalar(face, "Baseline")?,
            ascender: scalar(face, "Ascender")?,
            descender: scalar(face, "Descender")?,
            line_height: scalar(face, "LineHeight")?,
            spacing: number(&data["normalSpacingOffset"]).unwrap_or(0.0),
            normal_style: number(&data["normalStyle"]).unwrap_or(0.0),
            atlas: [scalar(face, "AtlasWidth")?, scalar(face, "AtlasHeight")?],
            glyphs: HashMap::new(),
            pairs: HashMap::new(),
        };
        if font.point_size <= 0.0
            || font.scale <= 0.0
            || font.line_height <= 0.0
            || font.atlas.iter().any(|&v| v <= 0.0)
            || font.ascender < font.descender
        {
            return Err("TMP: invalid recovered font metrics".into());
        }
        for data in array(data, "m_glyphInfoList")? {
            let c = data["id"]
                .as_i64()
                .and_then(|id| u32::try_from(id).ok())
                .and_then(char::from_u32)
                .ok_or("TMP: invalid glyph id")?;
            let glyph = Glyph {
                x: scalar(data, "x")?,
                y: scalar(data, "y")?,
                width: scalar(data, "width")?,
                height: scalar(data, "height")?,
                x_offset: scalar(data, "xOffset")?,
                y_offset: scalar(data, "yOffset")?,
                advance: scalar(data, "xAdvance")?,
                scale: scalar(data, "scale")?,
            };
            // Legacy TMP synthesizes space metrics outside the atlas bounds.
            if glyph.width < 0.0
                || glyph.height < 0.0
                || glyph.scale <= 0.0
                || (!c.is_whitespace()
                    && (glyph.x < 0.0
                        || glyph.y < 0.0
                        || glyph.x + glyph.width > font.atlas[0]
                        || glyph.y + glyph.height > font.atlas[1]))
            {
                return Err(format!(
                    "TMP: invalid metrics/atlas rectangle for U+{:04X}",
                    c as u32
                ));
            }
            if font.glyphs.insert(c, glyph).is_some() {
                return Err(format!("TMP: duplicate glyph U+{:04X}", c as u32));
            }
        }
        for pair in array(&data["m_kerningInfo"], "kerningPairs")? {
            let character = |key: &str| {
                pair[key]
                    .as_i64()
                    .and_then(|id| u32::try_from(id).ok())
                    .and_then(char::from_u32)
                    .ok_or_else(|| format!("TMP: invalid {key}"))
            };
            let first = character("m_FirstGlyph")?;
            let second = character("m_SecondGlyph")?;
            let adjustments = if pair["m_FirstGlyphAdjustments"].is_badvalue() {
                (
                    Adjustment {
                        advance: scalar(pair, "xOffset")?,
                        ..Adjustment::default()
                    },
                    Adjustment::default(),
                )
            } else {
                (
                    Adjustment::read(&pair["m_FirstGlyphAdjustments"])?,
                    Adjustment::read(&pair["m_SecondGlyphAdjustments"])?,
                )
            };
            font.pairs.entry((first, second)).or_insert(adjustments);
        }
        Ok(font)
    }

    fn missing(&self, text: &str) -> BTreeSet<char> {
        text.chars()
            .filter(|c| !matches!(c, '\r' | '\n') && !self.glyphs.contains_key(c))
            .collect()
    }

    fn adjustment(&self, chars: &[char], i: usize, enabled: bool) -> Adjustment {
        if !enabled {
            return Adjustment::default();
        }
        let next = chars
            .get(i + 1)
            .and_then(|&c| self.pairs.get(&(chars[i], c)))
            .map(|p| p.0)
            .unwrap_or_default();
        let previous = i
            .checked_sub(1)
            .and_then(|n| self.pairs.get(&(chars[n], chars[i])))
            .map(|p| p.1)
            .unwrap_or_default();
        next.add(previous)
    }
}

fn missing_description(missing: &BTreeSet<char>) -> String {
    missing
        .iter()
        .map(|&c| format!("U+{:04X} ({c})", c as u32))
        .collect::<Vec<_>>()
        .join(", ")
}

fn select_text<'a>(
    data: &'a Yaml,
    label: Option<&'a Yaml>,
    font: &Font,
    id: i64,
    notes: &mut Vec<String>,
) -> Option<&'a str> {
    let Some(serialized) = data["m_text"].as_str() else {
        notes.push(format!(
            "TMP {id}: missing serialized m_text; no label-name substitute"
        ));
        return None;
    };
    if let Some(english) = label.and_then(|l| l["englishLocalization"].as_str()) {
        let missing = font.missing(english);
        if missing.is_empty() {
            return Some(english);
        }
        notes.push(format!(
            "TMP {id}: English localization missing glyphs {}; label omitted",
            missing_description(&missing)
        ));
    } else if serialized.starts_with("#autoLOC_") {
        notes.push(format!(
            "TMP {id}: English localization unavailable; retaining serialized token {serialized:?}"
        ));
    }
    let missing = font.missing(serialized);
    if !missing.is_empty() {
        notes.push(format!(
            "TMP {id}: serialized text missing glyphs {}; label omitted without substitution",
            missing_description(&missing)
        ));
        return None;
    }
    Some(serialized)
}

fn property<'a>(material: &'a Yaml, list: &str, key: &str) -> Option<&'a Yaml> {
    material["m_SavedProperties"][list]
        .as_vec()?
        .iter()
        .find_map(|entry| {
            let pair = entry.as_vec()?;
            (pair.first()?.as_str()? == key)
                .then(|| pair.get(1))
                .flatten()
        })
}

fn material_float(material: &Yaml, key: &str, default: f64) -> f64 {
    property(material, "m_Floats", key)
        .and_then(number)
        .unwrap_or(default)
}

fn color(data: &Yaml) -> Result<[f64; 4], String> {
    Ok([
        scalar(data, "r")?,
        scalar(data, "g")?,
        scalar(data, "b")?,
        scalar(data, "a")?,
    ])
}

fn byte(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn bake(atlas: &Texture, tint: [u8; 4], material: &Yaml, options: SdfOptions) -> Texture {
    let ratio = material_float(material, "_ScaleRatioA", 1.0);
    let dilate = options
        .face_dilate_override
        .unwrap_or_else(|| material_float(material, "_FaceDilate", 0.0));
    let weight = (material_float(material, "_WeightNormal", 0.0) / 4.0 + dilate) * ratio * 0.5;
    let low = options.edge_min - weight;
    let high = options.edge_max - weight;
    let mut rgba = Vec::with_capacity(atlas.rgba.len());
    for pixel in atlas.rgba.chunks_exact(4) {
        let t = ((f64::from(pixel[3]) / 255.0 - low) / (high - low)).clamp(0.0, 1.0);
        let coverage = t * t * (3.0 - 2.0 * t);
        rgba.extend_from_slice(&[
            tint[0],
            tint[1],
            tint[2],
            byte(coverage * f64::from(tint[3]) / 255.0),
        ]);
    }
    Texture {
        width: atlas.width,
        height: atlas.height,
        rgba,
        srgb: false,
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    size: [f64; 2],
    pivot: [f64; 2],
}

fn bounds(rect: &Yaml, node: &Node, graph: &SceneGraph) -> Result<Bounds, String> {
    let mut size = [
        scalar(&rect["m_SizeDelta"], "x")?,
        scalar(&rect["m_SizeDelta"], "y")?,
    ];
    for (i, axis) in ["x", "y"].iter().enumerate() {
        let stretch = scalar(&rect["m_AnchorMax"], axis)? - scalar(&rect["m_AnchorMin"], axis)?;
        if stretch != 0.0 {
            let mut current = node.parent;
            let mut ancestors = Vec::new();
            while let Some(id) = current {
                if ancestors.contains(&id) {
                    return Err("RectTransform parent cycle".into());
                }
                ancestors.push(id);
                let parent = graph
                    .nodes
                    .iter()
                    .find(|p| p.transform_id == id)
                    .ok_or("missing rect parent")?;
                let raw = parent
                    .rect_transform
                    .as_ref()
                    .ok_or("stretched RectTransform has non-rect parent")?;
                let delta = scalar(&raw["m_SizeDelta"], axis)?;
                let factor =
                    scalar(&raw["m_AnchorMax"], axis)? - scalar(&raw["m_AnchorMin"], axis)?;
                if factor == 0.0 {
                    let mut parent_size = delta;
                    for &child in ancestors.iter().rev().skip(1) {
                        let raw = graph
                            .nodes
                            .iter()
                            .find(|p| p.transform_id == child)
                            .and_then(|p| p.rect_transform.as_ref())
                            .ok_or("missing ancestor rect")?;
                        parent_size = scalar(&raw["m_SizeDelta"], axis)?
                            + parent_size
                                * (scalar(&raw["m_AnchorMax"], axis)?
                                    - scalar(&raw["m_AnchorMin"], axis)?);
                    }
                    size[i] += stretch * parent_size;
                    break;
                }
                current = parent.parent;
                if current.is_none() {
                    return Err("cannot resolve stretched root RectTransform".into());
                }
            }
            if ancestors.is_empty() {
                return Err("stretched RectTransform has no parent".into());
            }
        }
    }
    if size.iter().any(|&v| v <= 0.0 || !v.is_finite()) {
        return Err("invalid RectTransform size".into());
    }
    Ok(Bounds {
        size,
        pivot: [
            scalar(&rect["m_Pivot"], "x")?,
            scalar(&rect["m_Pivot"], "y")?,
        ],
    })
}

struct Geometry {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

fn geometry(
    text: &str,
    data: &Yaml,
    font: &Font,
    rect: Bounds,
    material: &Yaml,
    options: SdfOptions,
) -> Result<Geometry, String> {
    if flag(&data["m_enableAutoSizing"]) == Some(true) {
        return Err("automatic font sizing is not implemented".into());
    }
    if flag(&data["m_isRightToLeft"]) == Some(true) {
        return Err("right-to-left layout is not implemented".into());
    }
    if flag(&data["m_enableVertexGradient"]) == Some(true) {
        return Err("vertex color gradients are not implemented".into());
    }
    if data["m_fontStyle"].as_i64().unwrap_or(0) != 0
        || data["m_fontWeight"].as_i64().unwrap_or(400) != 400
    {
        return Err("non-normal font styles/weights are not implemented".into());
    }
    if flag(&data["m_isRichText"]) == Some(true) && text.contains('<') {
        return Err("rich-text tags are not implemented".into());
    }
    if text.contains('\t') {
        return Err("tab stops are not implemented".into());
    }
    if !font.missing(text).is_empty() {
        return Err(format!(
            "missing glyphs {}",
            missing_description(&font.missing(text))
        ));
    }
    let font_size = scalar(data, "m_fontSize")?;
    let scale = font_size / font.point_size
        * font.scale
        * if flag(&data["m_isOrthographic"]) == Some(true) {
            1.0
        } else {
            0.1
        };
    if scale <= 0.0 || !scale.is_finite() {
        return Err("invalid font scale".into());
    }
    let margin = &data["m_margin"];
    let [left, top, right, bottom] =
        ["x", "y", "z", "w"].map(|k| number(&margin[k]).unwrap_or(0.0));
    let width = rect.size[0] - left - right;
    if width <= 0.0 || rect.size[1] - top - bottom <= 0.0 {
        return Err("margins consume the RectTransform".into());
    }
    let alignment = data["m_textAlignment"]
        .as_i64()
        .ok_or("missing m_textAlignment")?;
    let horizontal = alignment & 0xff;
    let vertical = alignment & !0xff;
    if !matches!(horizontal, 1 | 2 | 4) || !matches!(vertical, 256 | 512 | 1024 | 2048 | 4096) {
        return Err(format!("unsupported TMP alignment {alignment}"));
    }
    let character_spacing = number(&data["m_characterSpacing"]).unwrap_or(0.0) + font.spacing;
    let word_spacing = number(&data["m_wordSpacing"]).unwrap_or(0.0);
    let line_spacing = number(&data["m_lineSpacing"]).unwrap_or(0.0);
    let paragraph_spacing = number(&data["m_paragraphSpacing"]).unwrap_or(0.0);
    let ratio = material_float(material, "_ScaleRatioA", 1.0);
    let gradient = material_float(material, "_GradientScale", 1.0);
    let dilate = options
        .face_dilate_override
        .unwrap_or_else(|| material_float(material, "_FaceDilate", 0.0));
    let padding = (((dilate
        + material_float(material, "_OutlineSoftness", 0.0)
        + material_float(material, "_OutlineWidth", 0.0))
        * ratio)
        .max(0.0)
        + if flag(&data["m_enableExtraPadding"]) == Some(true) {
            4.0
        } else {
            0.0
        })
    .min(1.0)
        * gradient
        + 0.5;
    let style_padding = font.normal_style / 4.0 * gradient * ratio;
    let padding = padding.min(gradient - style_padding).max(0.0);
    let normalized = text.replace("\r\n", "\n").replace('\r', "");
    let lines: Vec<Vec<char>> = normalized
        .split('\n')
        .map(|s| s.chars().collect())
        .collect();
    let kerning = flag(&data["m_enableKerning"]) == Some(true);
    let line_step = (font.line_height + line_spacing + paragraph_spacing) * scale;
    let mut result = Geometry {
        vertices: Vec::new(),
        indices: Vec::new(),
    };
    let mut ranges = Vec::new();
    let mut ascender = f64::NEG_INFINITY;
    let mut descender = f64::INFINITY;
    for (line_number, chars) in lines.iter().enumerate() {
        let start = result.vertices.len();
        let mut pen = 0.0;
        let mut max_advance = 0.0;
        let line_offset = line_number as f64 * line_step;
        for (i, &c) in chars.iter().enumerate() {
            let glyph = font.glyphs[&c];
            let glyph_scale = scale * glyph.scale;
            let adjustment = font.adjustment(chars, i, kerning);
            ascender = ascender.max(font.ascender * glyph_scale);
            descender = descender.min(font.descender * glyph_scale - line_offset);
            if !c.is_whitespace() && glyph.width > 0.0 && glyph.height > 0.0 {
                let x0 =
                    pen + (glyph.x_offset - padding - style_padding + adjustment.x) * glyph_scale;
                let y1 = (font.baseline + glyph.y_offset + padding + adjustment.y) * glyph_scale
                    - line_offset;
                let x1 = x0 + (glyph.width + 2.0 * (padding + style_padding)) * glyph_scale;
                let y0 = y1 - (glyph.height + 2.0 * padding) * glyph_scale;
                let u0 = (glyph.x - padding - style_padding) / font.atlas[0];
                let u1 = (glyph.x + glyph.width + padding + style_padding) / font.atlas[0];
                // SaveGlyphVertexInfo: Unity TL v=1-(y-padding)/H, PNG TL v=1-Unity v.
                let v0 = (glyph.y - padding - style_padding) / font.atlas[1];
                let v1 = (glyph.y + glyph.height + padding + style_padding) / font.atlas[1];
                let base =
                    u32::try_from(result.vertices.len()).map_err(|_| "too many glyph vertices")?;
                for (x, y, u, v) in [
                    (x0, y0, u0, v1),
                    (x0, y1, u0, v0),
                    (x1, y1, u1, v0),
                    (x1, y0, u1, v1),
                ] {
                    result.vertices.push(Vertex {
                        pos: [x as f32, y as f32, 0.0],
                        uv: [u as f32, v as f32],
                    });
                }
                result.indices.extend_from_slice(&[
                    base,
                    base + 1,
                    base + 2,
                    base + 2,
                    base + 3,
                    base,
                ]);
            }
            pen += (glyph.advance + character_spacing + adjustment.advance) * glyph_scale;
            if c.is_whitespace() {
                pen += word_spacing * glyph_scale;
            } else {
                max_advance = pen - character_spacing * glyph_scale;
            }
        }
        if max_advance > width + 0.0001 && flag(&data["m_enableWordWrapping"]) == Some(true) {
            return Err(format!(
                "text advance {max_advance:.4} exceeds margin width {width:.4}; automatic wrapping is not implemented"
            ));
        }
        let x = -rect.pivot[0] * rect.size[0]
            + left
            + match horizontal {
                2 => (width - max_advance) * 0.5,
                4 => width - max_advance,
                _ => 0.0,
            };
        ranges.push((start, result.vertices.len(), x));
    }
    if result.vertices.is_empty() {
        return Ok(result);
    }
    let center = (0.5 - rect.pivot[1]) * rect.size[1];
    // 514 = Center in the installed legacy enum, not geometric Midline (4098).
    let y = match vertical {
        256 => (1.0 - rect.pivot[1]) * rect.size[1] - top - ascender,
        512 => center - (ascender + top + descender - bottom) * 0.5,
        1024 => -rect.pivot[1] * rect.size[1] - descender + bottom,
        2048 => center,
        4096 => {
            let min = result
                .vertices
                .iter()
                .map(|v| f64::from(v.pos[1]))
                .fold(f64::INFINITY, f64::min);
            let max = result
                .vertices
                .iter()
                .map(|v| f64::from(v.pos[1]))
                .fold(f64::NEG_INFINITY, f64::max);
            center - (max + top + min - bottom) * 0.5
        }
        _ => unreachable!(),
    };
    for (start, end, x) in ranges {
        for vertex in &mut result.vertices[start..end] {
            vertex.pos[0] += x as f32;
            vertex.pos[1] += y as f32;
            if !vertex.pos.iter().all(|v| v.is_finite()) {
                return Err("non-finite glyph vertex".into());
            }
        }
    }
    Ok(result)
}

fn build(
    root: &Yaml,
    scene: &Scene,
    graph: &SceneGraph,
    font: &Font,
    atlas: &Texture,
    options: SdfOptions,
) -> Result<TmpScene, String> {
    let components = array(root, "textComponents")?;
    let labels = array(root, "labels")?;
    let support = array(root, "fontSupport")?;
    let mut result = TmpScene::default();
    result.diagnostics.push(format!("TMP: limited CPU SDF coverage bake of original atlas alpha; smoothstep({:.3}, {:.3}) shifted by (_WeightNormal/4 + _FaceDilate)*_ScaleRatioA/2; configure with load_with_options/SdfOptions; no screen-space SDF, lighting, outlines or underlay", options.edge_min, options.edge_max));
    result.diagnostics.push("TMP: legacy 514 = Center (horizontal advance centering, ascender/descender vertical centering); perspective scale = fontSize/PointSize*fontInfo.Scale*0.1; glyph UVs use UnityPy PNG row order; graph world matrices/layers are preserved".into());
    let mut textures = HashMap::new();
    let mut seen = BTreeSet::new();
    for (ordinal, component) in components.iter().enumerate() {
        let id = component["pathID"]
            .as_i64()
            .ok_or("TMP: component pathID missing")?;
        if !seen.insert(id) {
            return Err(format!("TMP: duplicate component {id}"));
        }
        let data = &component["data"];
        if flag(&data["m_Enabled"]) != Some(true) {
            continue;
        }
        let Some(owner) = reference(&data["m_GameObject"]) else {
            result
                .diagnostics
                .push(format!("TMP {id}: missing owning GameObject"));
            continue;
        };
        let Some(node) = graph.nodes.iter().find(|n| n.game_object_id == owner) else {
            result.diagnostics.push(format!(
                "TMP {id}: GameObject {owner} not present in scene graph"
            ));
            continue;
        };
        if !node.active_in_hierarchy {
            continue;
        }
        let Some(document) = scene
            .document(id)
            .filter(|d| d.class_id == 114 && !d.stripped)
        else {
            result
                .diagnostics
                .push(format!("TMP {id}: no matching scene MonoBehaviour"));
            continue;
        };
        let live = &document.data["MonoBehaviour"];
        if reference(&live["m_GameObject"]) != Some(owner) {
            result
                .diagnostics
                .push(format!("TMP {id}: recovered/scene owner mismatch"));
            continue;
        }
        if flag(&live["m_Enabled"]) != Some(true) {
            continue;
        }
        let renderer_id = reference(&data["m_renderer"]);
        let Some(renderer) = node
            .renderers
            .iter()
            .find(|r| Some(r.component_id) == renderer_id)
        else {
            result.diagnostics.push(format!(
                "TMP {id}: referenced TMP MeshRenderer absent from owning graph node"
            ));
            continue;
        };
        if !renderer.enabled {
            continue;
        }
        if scene
            .document(renderer.component_id)
            .is_none_or(|d| d.class_id != 23)
        {
            result.diagnostics.push(format!(
                "TMP {id}: referenced renderer is not a scene MeshRenderer"
            ));
            continue;
        }
        if reference(&data["m_fontAsset"]) != Some(font.id) {
            result.diagnostics.push(format!(
                "TMP {id}: font reference is not the recovered font {}; no substitution",
                font.id
            ));
            continue;
        }
        let label = labels.iter().find(|l| {
            l["componentPathID"].as_i64() == Some(id)
                && l["gameObjectPathID"].as_i64() == Some(owner)
        });
        let original_rect = label
            .and_then(|l| l["layoutAndRenderer"].as_vec())
            .and_then(|items| {
                items.iter().find(|item| {
                    item["type"].as_str() == Some("RectTransform")
                        && item["pathID"].as_i64() == Some(node.transform_id)
                })
            });
        let rect = original_rect
            .map(|r| &r["data"])
            .or(node.rect_transform.as_ref());
        let Some(rect) = rect else {
            result
                .diagnostics
                .push(format!("TMP {id}: no RectTransform layout"));
            continue;
        };
        let material_id = reference(&data["m_sharedMaterial"]);
        let Some(material) = support
            .iter()
            .find(|m| m["type"].as_str() == Some("Material") && m["pathID"].as_i64() == material_id)
            .map(|m| &m["data"])
        else {
            result
                .diagnostics
                .push(format!("TMP {id}: original shared material not recovered"));
            continue;
        };
        let Some(text) = select_text(data, label, font, id, &mut result.diagnostics) else {
            continue;
        };
        let prepared = (|| {
            let bounds = bounds(rect, node, graph)?;
            let geometry = geometry(text, data, font, bounds, material, options)?;
            let font_color = color(&data["m_fontColor"])?;
            let face_color = property(material, "m_Colors", "_FaceColor")
                .map(color)
                .transpose()?
                .unwrap_or([1.0; 4]);
            let tint = std::array::from_fn(|i| byte(font_color[i] * face_color[i]));
            Ok::<_, String>((geometry, tint))
        })();
        let (geometry, tint) = match prepared {
            Ok(value) => value,
            Err(reason) => {
                result
                    .diagnostics
                    .push(format!("TMP {id}: {reason}; label omitted"));
                continue;
            }
        };
        if geometry.indices.is_empty() {
            continue;
        }
        let texture_index = *textures.entry((material_id, tint)).or_insert_with(|| {
            let index = result.textures.len();
            result.textures.push(bake(atlas, tint, material, options));
            index
        });
        result.draws.push(PreparedDraw {
            game_object_id: owner,
            // Reserved high keys must not be offset as if they were asset mesh indices.
            mesh_index: usize::MAX - ordinal,
            submesh_index: usize::MAX - ordinal,
            vertices: Arc::new(geometry.vertices),
            indices: Arc::new(geometry.indices),
            texture_index,
            world_matrix: node.world_matrix,
            layer: node.layer,
            transparent: true,
        });
    }
    result.diagnostics.push(format!(
        "TMP: {} world-space labels, {} shared color/material atlases from {} recovered components",
        result.draws.len(),
        result.textures.len(),
        components.len()
    ));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksp_assets::unity::{self, Scene};

    fn yaml(text: &str) -> Yaml {
        parse(text).unwrap()
    }

    fn font() -> Font {
        Font::read(&yaml(r#"
pathID: 100
 data: {}
"#.replace("\n data: {}", r#"
data:
  m_fontInfo: {PointSize: 10, Scale: 1, Baseline: 1, Ascender: 8, Descender: -2, LineHeight: 12, AtlasWidth: 64, AtlasHeight: 64}
  normalSpacingOffset: 0
  normalStyle: 0
  m_glyphInfoList:
    - {id: 65, x: 4, y: 5, width: 5, height: 7, xOffset: 1, yOffset: 7, xAdvance: 6, scale: 1}
    - {id: 86, x: 18, y: 7, width: 5, height: 7, xOffset: 0, yOffset: 7, xAdvance: 6, scale: 1}
    - {id: 103, x: 30, y: 20, width: 5, height: 7, xOffset: 0, yOffset: 5, xAdvance: 6, scale: 1}
    - {id: 32, x: 0, y: 80, width: 3, height: 10, xOffset: 0, yOffset: 8, xAdvance: 3, scale: 1}
  m_kerningInfo:
    kerningPairs:
      - m_FirstGlyph: 65
        m_FirstGlyphAdjustments: {xPlacement: 0.5, yPlacement: 1, xAdvance: -2, yAdvance: 0}
        m_SecondGlyph: 86
        m_SecondGlyphAdjustments: {xPlacement: 0.25, yPlacement: -1, xAdvance: 0, yAdvance: 0}
"#).as_str())).unwrap()
    }

    fn data() -> Yaml {
        yaml(
            r#"m_fontSize: 10
m_fontWeight: 400
m_textAlignment: 514
m_isOrthographic: 0
m_enableKerning: 1
m_enableWordWrapping: 1
m_margin: {x: 1, y: 2, z: 3, w: 4}
"#,
        )
    }

    fn material() -> Yaml {
        yaml(
            "m_SavedProperties: {m_Floats: [[_GradientScale, 1], [_FaceDilate, 0], [_WeightNormal, 0], [_ScaleRatioA, 1]], m_Colors: [[_FaceColor, {r: 1, g: 1, b: 1, a: 1}]]}",
        )
    }

    fn close(a: f32, b: f64) {
        assert!((f64::from(a) - b).abs() < 0.00001, "{a} != {b}");
    }

    #[test]
    fn metrics_perspective_scale_pair_adjustments_and_center_514() {
        let font = font();
        let rect = Bounds {
            size: [20.0, 12.0],
            pivot: [0.25, 0.25],
        };
        let geometry = geometry(
            "AV",
            &data(),
            &font,
            rect,
            &material(),
            SdfOptions::default(),
        )
        .unwrap();
        assert_eq!(geometry.vertices.len(), 8);
        assert_eq!(geometry.indices, [0, 1, 2, 2, 3, 0, 4, 5, 6, 6, 7, 4]);
        // Advance (6 - 2 + 6)*.1 = 1, inset width=16, rect left=-5.
        let start = -5.0 + 1.0 + (16.0 - 1.0) / 2.0;
        close(geometry.vertices[0].pos[0], start + (1.0 - 0.5 + 0.5) * 0.1);
        close(
            geometry.vertices[4].pos[0],
            start + 0.4 + (-0.5 + 0.25) * 0.1,
        );
        let anchor_y = 3.0 - (0.8 + 2.0 - 0.2 - 4.0) / 2.0;
        close(
            geometry.vertices[1].pos[1],
            anchor_y + (1.0 + 7.0 + 0.5 + 1.0) * 0.1,
        );
        close(
            geometry.vertices[5].pos[1],
            anchor_y + (1.0 + 7.0 + 0.5 - 1.0) * 0.1,
        );
    }

    #[test]
    fn baseline_descender_and_png_rows_are_not_inverted() {
        let font = font();
        let data = yaml("m_fontSize: 10\nm_textAlignment: 2049\nm_isOrthographic: 1");
        let geometry = geometry(
            "Ag",
            &data,
            &font,
            Bounds {
                size: [30.0, 12.0],
                pivot: [0.0, 0.5],
            },
            &material(),
            SdfOptions::default(),
        )
        .unwrap();
        close(geometry.vertices[1].pos[1], 8.5);
        close(geometry.vertices[0].pos[1], 0.5);
        close(geometry.vertices[4].pos[1], -1.5);
        // The four corners must keep glyph top/left mapped to PNG's first
        // atlas row/column; a flip here turns otherwise-correct glyphs over.
        close(geometry.vertices[1].uv[0], 3.5 / 64.0);
        close(geometry.vertices[1].uv[1], 4.5 / 64.0);
        close(geometry.vertices[2].uv[0], (4.0 + 5.0 + 0.5) / 64.0);
        close(geometry.vertices[2].uv[1], 4.5 / 64.0);
        close(geometry.vertices[0].uv[0], 3.5 / 64.0);
        close(geometry.vertices[0].uv[1], 12.5 / 64.0);
        close(geometry.vertices[3].uv[0], (4.0 + 5.0 + 0.5) / 64.0);
        close(geometry.vertices[3].uv[1], 12.5 / 64.0);
        assert!(geometry.vertices[1].pos[1] > geometry.vertices[0].pos[1]);
    }

    #[test]
    fn localization_requires_complete_coverage_and_never_uses_object_names() {
        let font = font();
        let data = yaml("m_text: AV");
        let label = yaml(
            "gameObjectName: MADE_UP_LABEL\nenglishLocalization: AV\ninstalledLocalization: {value: 'АV'}",
        );
        let mut notes = Vec::new();
        assert_eq!(
            select_text(&data, Some(&label), &font, 7, &mut notes),
            Some("AV")
        );
        assert!(notes.is_empty());
        let label = yaml("gameObjectName: MADE_UP_LABEL\ninstalledLocalization: {value: 'VA'}");
        assert_eq!(
            select_text(&data, Some(&label), &font, 7, &mut notes),
            Some("AV")
        );
        assert!(select_text(&yaml("m_text: 'Ж'"), None, &font, 7, &mut notes).is_none());
        assert!(notes.last().unwrap().contains("U+0416"));
        assert!(select_text(&yaml("gameObjectName: AV"), None, &font, 7, &mut notes).is_none());
    }

    #[test]
    fn sdf_alpha_is_smooth_coverage_and_material_weight_shifts_threshold() {
        let atlas = Texture {
            width: 3,
            height: 1,
            rgba: vec![0, 0, 0, 0, 0, 0, 0, 128, 0, 0, 0, 255],
            srgb: false,
        };
        let plain = bake(
            &atlas,
            [200, 100, 0, 128],
            &material(),
            SdfOptions::default(),
        );
        assert_eq!(&plain.rgba[..4], &[200, 100, 0, 0]);
        assert!((60..=72).contains(&plain.rgba[7]));
        assert_eq!(plain.rgba[11], 128);
        let dilated = bake(
            &atlas,
            [200, 100, 0, 128],
            &material(),
            SdfOptions {
                face_dilate_override: Some(0.1),
                ..SdfOptions::default()
            },
        );
        assert!(dilated.rgba[7] > plain.rgba[7]);
    }

    #[test]
    fn whitespace_has_advance_but_no_atlas_quad() {
        let font = font();
        let geometry = geometry(
            "A A",
            &data(),
            &font,
            Bounds {
                size: [30.0, 12.0],
                pivot: [0.5; 2],
            },
            &material(),
            SdfOptions::default(),
        )
        .unwrap();
        assert_eq!(geometry.vertices.len(), 8);
        close(
            geometry.vertices[4].pos[0] - geometry.vertices[0].pos[0],
            0.9,
        );
    }

    #[test]
    fn recovered_components_respect_graph_activity_renderer_and_world_matrix() {
        let scene = Scene::from_documents(
            unity::parse(
                r#"--- !u!1 &1
GameObject:
  m_Name: NOT_A_LABEL
  m_IsActive: 1
  m_Layer: 5
  m_Component: [{component: {fileID: 2}}, {component: {fileID: 3}}, {component: {fileID: 4}}]
--- !u!224 &2
RectTransform:
  m_GameObject: {fileID: 1}
  m_LocalPosition: {x: 7, y: 8, z: 9}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 2, y: 3, z: 4}
  m_Father: {fileID: 0}
  m_AnchorMin: {x: 0.5, y: 0.5}
  m_AnchorMax: {x: 0.5, y: 0.5}
  m_SizeDelta: {x: 30, y: 12}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!23 &3
MeshRenderer:
  m_GameObject: {fileID: 1}
  m_Enabled: 1
--- !u!114 &4
MonoBehaviour:
  m_GameObject: {fileID: 1}
  m_Enabled: 1
"#,
            )
            .unwrap(),
        )
        .unwrap();
        let mut graph = SceneGraph::from_scene(&scene).unwrap();
        let root = yaml(
            r#"textComponents:
- pathID: 4
  data:
    m_GameObject: {m_PathID: 1}
    m_Enabled: 1
    m_renderer: {m_PathID: 3}
    m_fontAsset: {m_PathID: 100}
    m_sharedMaterial: {m_PathID: 101}
    m_text: AV
    m_fontSize: 10
    m_textAlignment: 514
    m_fontColor: {r: 1, g: 0.5, b: 0, a: 1}
labels: []
fontSupport:
- type: Material
  pathID: 101
  data:
    m_SavedProperties:
      m_Floats: [[_GradientScale, 1]]
"#,
        );
        let atlas = Texture {
            width: 64,
            height: 64,
            rgba: vec![128; 64 * 64 * 4],
            srgb: false,
        };
        let run = |graph: &SceneGraph| {
            build(&root, &scene, graph, &font(), &atlas, SdfOptions::default()).unwrap()
        };
        let result = run(&graph);
        assert_eq!(result.draws.len(), 1);
        assert_eq!(result.textures.len(), 1);
        let draw = &result.draws[0];
        assert_eq!(draw.world_matrix, graph.nodes[0].world_matrix);
        assert_eq!(draw.layer, 5);
        assert_eq!(draw.texture_index, 0);
        assert_eq!(draw.mesh_index, usize::MAX);
        assert_eq!(draw.submesh_index, usize::MAX);
        assert!(draw.transparent);
        graph.nodes[0].renderers[0].enabled = false;
        assert!(run(&graph).draws.is_empty());
        graph.nodes[0].renderers[0].enabled = true;
        graph.set_active(1, false).unwrap();
        assert!(run(&graph).draws.is_empty());
    }
}
