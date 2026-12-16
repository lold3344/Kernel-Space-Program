use std::{collections::HashMap, path::Path};

pub fn contains(r: OverlayRect, p: [f32; 2]) -> bool {
    p[0] >= r.x && p[0] < r.x + r.width && p[1] >= r.y && p[1] < r.y + r.height
}

use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    texture::{Texture, decode_png},
    ui::{ComponentKind, Rect, RectTransformLayout},
};
use ksp_render::{
    overlay::{OverlayImage, OverlayRect},
    scene::Vertex,
    window::{SceneHandle, WindowDevice, WindowError},
};

pub fn upload(renderer: &mut WindowDevice, texture: &Texture) -> Result<SceneHandle, WindowError> {
    renderer.load_scene(
        &[Vertex {
            pos: [0.; 3],
            uv: [0.; 2],
        }; 3],
        &[0, 1, 2],
        texture.width,
        texture.height,
        &texture.rgba,
    )
}

const CELL: usize = 48;
const SIZE: f32 = 30.;
pub struct Glyphs {
    pub pixels: Texture,
    metrics: Box<[fontdue::Metrics; 95]>,
}
impl Glyphs {
    pub fn load(path: &Path) -> Result<Self, String> {
        let font = fontdue::Font::from_bytes(
            std::fs::read(path).map_err(|e| e.to_string())?,
            fontdue::FontSettings::default(),
        )
        .map_err(str::to_owned)?;
        let (width, height) = (16 * CELL, 6 * CELL);
        let mut pixels = Texture {
            width: width as u32,
            height: height as u32,
            srgb: true,
            rgba: vec![0; width * height * 4],
        };
        let metrics = std::array::from_fn(|i| {
            let (m, bitmap) = font.rasterize(char::from(32 + i as u8), SIZE);
            let (x, y) = (i % 16 * CELL + 1, i / 16 * CELL + 1);
            for row in 0..m.height.min(CELL - 2) {
                for col in 0..m.width.min(CELL - 2) {
                    let j = ((y + row) * width + x + col) * 4;
                    pixels.rgba[j..j + 4].copy_from_slice(&[
                        255,
                        255,
                        255,
                        bitmap[row * m.width + col],
                    ]);
                }
            }
            m
        });
        Ok(Self {
            pixels,
            metrics: Box::new(metrics),
        })
    }

    pub fn text(
        &self,
        out: &mut Vec<OverlayImage>,
        texture: SceneHandle,
        rect: OverlayRect,
        value: &str,
    ) {
        let glyph = |c: char| {
            if (' '..='~').contains(&c) {
                c as usize - 32
            } else {
                '?' as usize - 32
            }
        };
        let advance: f32 = value
            .chars()
            .map(|c| self.metrics[glyph(c)].advance_width)
            .sum();
        if advance <= 0. || rect.width <= 0. || rect.height <= 0. {
            return;
        }
        let scale = (rect.height / SIZE).min(rect.width / advance);
        let mut x = rect.x + (rect.width - advance * scale) * 0.5;
        let baseline = rect.y + rect.height * 0.8;
        let (aw, ah) = (self.pixels.width as f32, self.pixels.height as f32);
        for c in value.chars() {
            let i = glyph(c);
            let m = self.metrics[i];
            let (u, v) = ((i % 16 * CELL + 1) as f32, (i / 16 * CELL + 1) as f32);
            let (w, h) = (m.width.min(CELL - 2) as f32, m.height.min(CELL - 2) as f32);
            if w > 0. && h > 0. && out.len() < out.capacity() {
                out.push(OverlayImage {
                    texture,
                    rect: OverlayRect {
                        x: x + m.xmin as f32 * scale,
                        y: baseline - (m.ymin as f32 + h) * scale,
                        width: w * scale,
                        height: h * scale,
                        ..rect
                    },
                    uv: [u / aw, v / ah, (u + w) / aw, (v + h) / ah],
                });
            }
            x += m.advance_width * scale;
        }
    }
}

pub enum Graphic {
    Image(usize),
    Text(String, f32, usize),
    Button {
        target: Option<i64>,
        method: Option<String>,
    },
}
pub struct Element {
    pub id: i64,
    pub parent_chain: Vec<RectTransformLayout>,
    pub graphic: Graphic,
    pub color: [f32; 4],
}
impl Element {
    pub fn rect(&self, w: f32, h: f32) -> OverlayRect {
        let viewport = Rect {
            min: [0.; 2],
            max: [f64::from(w), f64::from(h)],
        };
        let r = self
            .parent_chain
            .iter()
            .fold(viewport, |r, layout| layout.rect(r));
        OverlayRect {
            x: r.min[0] as f32,
            y: h - r.max[1] as f32,
            width: (r.max[0] - r.min[0]) as f32,
            height: (r.max[1] - r.min[1]) as f32,
            color: self.color,
        }
    }
}
#[derive(Default)]
pub struct Canvas {
    pub fonts: Vec<Glyphs>,
    pub elements: Vec<Element>,
    pub textures: Vec<Texture>,
}
impl Canvas {
    pub fn collect(assets: &SceneAssets, index: &GuidIndex) -> Self {
        let mut result = Self::default();
        eprintln!(
            "Canvas::collect: {} canvases, {} UI components, {} graph nodes",
            assets
                .ui
                .components
                .iter()
                .filter(|c| c.kind == ComponentKind::Canvas)
                .count(),
            assets.ui.components.len(),
            assets.graph.nodes.len()
        );
        let nodes: HashMap<_, _> = assets
            .graph
            .nodes
            .iter()
            .map(|n| (n.game_object_id, n))
            .collect();
        let parents: HashMap<_, _> = assets
            .graph
            .nodes
            .iter()
            .map(|n| (n.transform_id, n))
            .collect();
        let canvases: HashMap<_, _> = assets
            .ui
            .components
            .iter()
            .filter(|c| c.kind == ComponentKind::Canvas)
            .filter_map(|c| {
                let raw = &c.raw["Canvas"];
                Some((
                    c.game_object.as_ref()?.file_id,
                    (
                        c.enabled == Some(true),
                        raw["m_RenderMode"].as_i64() == Some(2),
                        raw["m_SortingOrder"].as_i64().unwrap_or(0),
                    ),
                ))
            })
            .collect();
        let mut sorted = Vec::new();
        let mut textures = HashMap::new();
        let mut fonts = HashMap::new();
        let mut drop_no_node = 0usize;
        let mut drop_disabled = 0usize;
        let mut drop_chain = 0usize;
        let mut drop_graphic = 0usize;
        for component in &assets.ui.components {
            let Some(node) = component
                .game_object
                .as_ref()
                .and_then(|r| nodes.get(&r.file_id))
                .copied()
                .filter(|n| n.active_in_hierarchy)
            else {
                drop_no_node += 1;
                continue;
            };
            if component.enabled != Some(true) {
                drop_disabled += 1;
                continue;
            }
            let raw = &component.raw["MonoBehaviour"];
            let mut chain = Vec::new();
            let mut order = Vec::new();
            let mut current = node;
            // Walk up the transform hierarchy collecting RectTransform layout
            // until a Canvas is reached. Intermediate plain Transforms do not
            // contribute layout but must not break the search.
            let canvas_order = loop {
                if let Some(&(enabled, world, sort)) = canvases.get(&current.game_object_id) {
                    if world {
                        if enabled && component.kind == ComponentKind::Text {
                            eprintln!(
                                "UI text {}: unsupported World Space Canvas {}",
                                component.file_id, current.game_object_id
                            );
                        }
                        break None;
                    }
                    break enabled.then_some(sort);
                }
                if let Some(raw) = &current.rect_transform
                    && let Ok(layout) = RectTransformLayout::from_yaml(raw)
                {
                    chain.push(layout);
                    order.push(raw["m_RootOrder"].as_i64().unwrap_or(0));
                }
                let Some(parent) = current.parent.and_then(|id| parents.get(&id)) else {
                    break None;
                };
                current = parent;
            };
            let Some(canvas_order) = canvas_order else {
                drop_chain += 1;
                continue;
            };
            chain.reverse();
            order.reverse();
            let color_data = if raw["m_Color"].is_badvalue() {
                &raw["m_fontColor"]
            } else {
                &raw["m_Color"]
            };
            let color = ["r", "g", "b", "a"].map(|key| {
                color_data[key]
                    .as_f64()
                    .or_else(|| color_data[key].as_i64().map(|v| v as f64))
                    .unwrap_or(1.) as f32
            });
            let graphic = match component.kind {
                ComponentKind::Text => {
                    let text = raw["m_Text"]
                        .as_str()
                        .or_else(|| raw["m_text"].as_str())
                        .unwrap_or_default();
                    if text.is_empty() {
                        eprintln!("UI text {}: no serialized string", component.file_id);
                    }
                    let Some(size) = [&raw["m_fontSize"], &raw["m_FontData"]["m_FontSize"]]
                        .into_iter()
                        .find_map(|v| v.as_f64().or_else(|| v.as_i64().map(|v| v as f64)))
                        .filter(|v| *v > 0. && *v <= f32::MAX as f64)
                    else {
                        eprintln!("UI text {}: invalid font size", component.file_id);
                        continue;
                    };
                    let path = match component.font_path(index) {
                        Ok(path) => path,
                        Err(error) => {
                            eprintln!("UI text {}: {error}", component.file_id);
                            continue;
                        }
                    };
                    let font = fonts.entry(path).or_insert_with(|| {
                        Glyphs::load(path).map(|glyphs| {
                            result.fonts.push(glyphs);
                            result.fonts.len() - 1
                        })
                    });
                    let font = match font {
                        Ok(id) => *id,
                        Err(error) => {
                            eprintln!("UI text {}: {}: {error}", component.file_id, path.display());
                            continue;
                        }
                    };
                    Graphic::Text(text.to_owned(), size as f32, font)
                }
                ComponentKind::Button if raw["m_Interactable"].as_i64() != Some(0) => {
                    let call = raw["m_OnClick"]["m_PersistentCalls"]["m_Calls"]
                        .as_vec()
                        .and_then(|calls| {
                            calls
                                .iter()
                                .find(|call| call["m_CallState"].as_i64() != Some(0))
                        });
                    Graphic::Button {
                        target: call.and_then(|c| c["m_Target"]["fileID"].as_i64()),
                        method: call
                            .and_then(|c| c["m_MethodName"].as_str())
                            .map(str::to_owned),
                    }
                }
                ComponentKind::Image | ComponentKind::RawImage => {
                    let r = if component.kind == ComponentKind::Image {
                        &raw["m_Sprite"]
                    } else {
                        &raw["m_Texture"]
                    };
                    let Some(guid) = r["guid"].as_str() else {
                        continue;
                    };
                    let id = (guid, r["fileID"].as_i64().unwrap_or(0));
                    let texture = if let Some(&texture) = textures.get(&id) {
                        texture
                    } else {
                        let decoded = index
                            .resolve(guid)
                            .and_then(|path| std::fs::read(path).ok())
                            .and_then(|bytes| decode_png(&bytes).ok());
                        let Some(decoded) = decoded else {
                            eprintln!(
                                "UI image {}: could not decode texture {guid}",
                                component.file_id
                            );
                            continue;
                        };
                        let texture = result.textures.len();
                        result.textures.push(decoded);
                        textures.insert(id, texture);
                        texture
                    };
                    Graphic::Image(texture)
                }
                _ => {
                    drop_graphic += 1;
                    continue;
                }
            };
            sorted.push((
                canvas_order,
                order,
                Element {
                    id: component.file_id,
                    parent_chain: chain,
                    graphic,
                    color,
                },
            ));
        }
        eprintln!(
            "Canvas::collect kept {} elements; dropped: {} no-node, {} disabled, {} broken-parent-chain, {} unknown-graphic",
            sorted.len(),
            drop_no_node,
            drop_disabled,
            drop_chain,
            drop_graphic
        );
        sorted.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        result.elements = sorted.into_iter().map(|(_, _, element)| element).collect();
        result
    }
}
