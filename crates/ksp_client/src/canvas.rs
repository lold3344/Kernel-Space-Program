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

const CELL: usize = 32;
const SIZE: f32 = 24.0;
const ATLAS_COLS: usize = 16;
const ATLAS_ROWS: usize = 16;
const ATLAS_CAP: usize = ATLAS_COLS * ATLAS_ROWS;

pub struct Glyphs {
    font: fontdue::Font,
    /// Atlas pixels. Interior mutability lets `text()` rasterise new glyphs
    /// from a shared `&LoadedScene` and keeps the texture upload consistent.
    pub pixels: std::cell::RefCell<Texture>,
    /// char → (atlas slot, metrics). Filled on demand so non-ASCII text
    /// (Cyrillic, CJK) renders instead of being replaced by '?'.
    cache: std::cell::RefCell<std::collections::HashMap<char, (usize, fontdue::Metrics)>>,
    next: std::cell::Cell<usize>,
}
impl Glyphs {
    pub fn load(path: &Path) -> Result<Self, String> {
        let font = fontdue::Font::from_bytes(
            std::fs::read(path).map_err(|e| e.to_string())?,
            fontdue::FontSettings::default(),
        )
        .map_err(str::to_owned)?;
        let (width, height) = (ATLAS_COLS * CELL, ATLAS_ROWS * CELL);
        Ok(Self {
            font,
            pixels: std::cell::RefCell::new(Texture {
                width: width as u32,
                height: height as u32,
                srgb: true,
                rgba: vec![0; width * height * 4],
            }),
            cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            next: std::cell::Cell::new(0),
        })
    }

    /// Rasterise a glyph into the atlas on first use, returning its slot.
    /// Call before `text()` to ensure the atlas is complete for re-upload.
    pub fn slot(&self, c: char) -> Option<(usize, fontdue::Metrics)> {
        if let Some(&hit) = self.cache.borrow().get(&c) {
            return Some(hit);
        }
        let slot = self.next.get();
        if slot >= ATLAS_CAP {
            return self.cache.borrow().get(&'?').copied();
        }
        let (m, bitmap) = self.font.rasterize(c, SIZE);
        self.next.set(slot + 1);
        let mut pixels = self.pixels.borrow_mut();
        let width = pixels.width as usize;
        let (x, y) = (slot % ATLAS_COLS * CELL + 1, slot / ATLAS_COLS * CELL + 1);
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
        drop(pixels);
        self.cache.borrow_mut().insert(c, (slot, m));
        Some((slot, m))
    }

    pub fn text(
        &self,
        out: &mut Vec<OverlayImage>,
        texture: SceneHandle,
        rect: OverlayRect,
        value: &str,
    ) {
        let chars: Vec<char> = value.chars().collect();
        let mut advance: f32 = 0.0;
        for &c in &chars {
            if let Some((_, m)) = self.slot(c) {
                advance += m.advance_width;
            }
        }
        if advance <= 0. || rect.width <= 0. || rect.height <= 0. {
            return;
        }
        let (aw, ah) = {
            let p = self.pixels.borrow();
            (p.width as f32, p.height as f32)
        };
        let scale = (rect.height / SIZE).min(rect.width / advance);
        let mut x = rect.x + (rect.width - advance * scale) * 0.5;
        let baseline = rect.y + rect.height * 0.8;
        for &c in &chars {
            let Some((i, m)) = self.slot(c) else { continue };
            let (u, v) = ((i % ATLAS_COLS * CELL + 1) as f32, (i / ATLAS_COLS * CELL + 1) as f32);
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
    /// Non-fatal UI problems collected during canvas build (4.5: replaces
    /// `eprintln!` on the hot path — the caller surfaces them via LoadEvent).
    pub diagnostics: Vec<String>,
}

impl Canvas {
    pub fn collect(assets: &SceneAssets, index: &GuidIndex) -> Self {
        let mut result = Self::default();
        let canvases = assets
            .ui
            .components
            .iter()
            .filter(|c| c.kind == ComponentKind::Canvas)
            .count();
        result.diagnostics.push(format!(
            "Canvas::collect: {canvases} canvases, {} UI components, {} documents",
            assets.ui.components.len(),
            assets.documents.documents().len()
        ));

        // Canvas map: GameObject file_id → (enabled, is_world_space, sort_order).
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

        // KSP's UI is often parented to a Canvas at runtime by scripts
        // (UIMasterController). Statically, many elements' transform chain
        // does not reach a Canvas. Fallback: if there's exactly one active
        // screen-space Canvas in the scene, treat all orphaned UI as its
        // children (Unity would do the same after script-driven reparenting).
        // KSP's UI is often parented to a Canvas at runtime by scripts
        // (UIMasterController). Statically, many elements' transform chain
        // does not reach a Canvas. Fallback: use the first active screen-space
        // Canvas as the default parent for orphaned UI elements.
        let default_canvas: Option<i64> = canvases
            .iter()
            .filter(|(_, (enabled, world, _))| *enabled && !*world)
            .min_by_key(|(_, (_, _, sort))| *sort)
            .map(|(id, _)| *id);

        // Transform lookup by file_id: both Transform (4) and RectTransform (224).
        // The hierarchy walks through both; only RectTransform contributes layout.
        let transforms: HashMap<i64, (bool, &yaml_rust2::Yaml)> = assets
            .documents
            .documents()
            .iter()
            .filter(|d| d.class_id == 4 || d.class_id == 224)
            .map(|d| {
                let is_rect = d.class_id == 224;
                let key = if is_rect { "RectTransform" } else { "Transform" };
                (d.file_id, (is_rect, &d.data[key]))
            })
            .collect();

        // Transform file_id → owning GameObject file_id.
        let transform_owner: HashMap<i64, i64> = assets
            .documents
            .documents()
            .iter()
            .filter(|d| d.class_id == 4 || d.class_id == 224)
            .filter_map(|d| {
                let key = if d.class_id == 4 { "Transform" } else { "RectTransform" };
                let owner = &d.data[key]["m_GameObject"]["fileID"];
                owner.as_i64().map(|go| (d.file_id, go))
            })
            .collect();

        // GameObject file_id → its RectTransform file_id (if any).
        let go_to_rect: HashMap<i64, i64> = assets
            .documents
            .documents()
            .iter()
            .filter(|d| d.class_id == 224)
            .filter_map(|d| {
                let go = d.data["RectTransform"]["m_GameObject"]["fileID"].as_i64()?;
                Some((go, d.file_id))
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
            let Some(go_id) = component.game_object.as_ref().map(|r| r.file_id) else {
                drop_no_node += 1;
                continue;
            };
            if component.enabled != Some(true) {
                drop_disabled += 1;
                continue;
            }
            let raw = &component.raw["MonoBehaviour"];

            // Walk up RectTransform hierarchy via m_Father, starting from the
            // GameObject's RectTransform. Collect layout until a Canvas is hit.
            let mut chain = Vec::new();
            let mut order = Vec::new();
            let mut current_rt = go_to_rect.get(&go_id).copied();
            let canvas_order = loop {
                let Some(rt_id) = current_rt else {
                    break None;
                };
                let Some((is_rect, rt)) = transforms.get(&rt_id) else {
                    break None;
                };
                // Check if this GameObject owns a Canvas.
                if let Some(go) = transform_owner.get(&rt_id)
                    && let Some(&(enabled, world, sort)) = canvases.get(go)
                {
                    if world {
                        if enabled && component.kind == ComponentKind::Text {
                            result.diagnostics.push(format!(
                                "UI text {}: unsupported World Space Canvas {}",
                                component.file_id, go
                            ));
                        }
                        break None;
                    }
                    break enabled.then_some(sort);
                }
                // Collect layout only from RectTransform; plain Transform is pass-through.
                if *is_rect {
                    if let Ok(layout) = RectTransformLayout::from_yaml(rt) {
                        chain.push(layout);
                        order.push(rt["m_RootOrder"].as_i64().unwrap_or(0));
                    }
                }
                // Move to parent transform (any type).
                current_rt = rt["m_Father"]["fileID"].as_i64().filter(|id| *id != 0);
            };
            let canvas_order = match canvas_order {
                Some(o) => Some(o),
                None => default_canvas.map(|sort| {
                    // Orphaned UI: KSP reparents to Canvas at runtime via scripts.
                    // Use element's own RectTransform only (chain so far) and the
                    // canvas sort order. Skip full hierarchy walk.
                    chain.clear();
                    order.clear();
                    if let Some(rt_id) = go_to_rect.get(&go_id)
                        && let Some((true, rt)) = transforms.get(rt_id)
                        && let Ok(layout) = RectTransformLayout::from_yaml(rt)
                    {
                        chain.push(layout);
                        order.push(rt["m_RootOrder"].as_i64().unwrap_or(0));
                    }
                    chain.reverse();
                    order.reverse();
                    sort
                }),
            };
            let Some(canvas_order) = canvas_order else {
                drop_chain += 1;
                if drop_chain <= 3 {
                    let mut trace = format!("UI {} chain broken:", component.file_id);
                    let mut rt = go_to_rect.get(&go_id).copied();
                    for _ in 0..10 {
                        let Some(id) = rt else { trace.push_str(" → [no rt]"); break };
                        trace.push_str(&format!(" → t:{id}"));
                        match transforms.get(&id) {
                            None => { trace.push_str("[missing]"); break }
                            Some((is_rect, r)) => {
                                let father = r["m_Father"]["fileID"].as_i64().unwrap_or(0);
                                trace.push_str(&format!("({}father:{father})", if *is_rect { "R," } else { "" }));
                                if let Some(go) = transform_owner.get(&id) {
                                    trace.push_str(&format!("[go:{go}]"));
                                    if canvases.contains_key(go) {
                                        trace.push_str("[CANVAS]");
                                        break;
                                    }
                                }
                                rt = if father == 0 { None } else { Some(father) };
                            }
                        }
                    }
                    result.diagnostics.push(trace);
                }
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
                        result
                            .diagnostics
                            .push(format!("UI text {}: no serialized string", component.file_id));
                    }
                    let Some(size) = [&raw["m_fontSize"], &raw["m_FontData"]["m_FontSize"]]
                        .into_iter()
                        .find_map(|v| v.as_f64().or_else(|| v.as_i64().map(|v| v as f64)))
                        .filter(|v| *v > 0. && *v <= f32::MAX as f64)
                    else {
                        result
                            .diagnostics
                            .push(format!("UI text {}: invalid font size", component.file_id));
                        continue;
                    };
                    let path = match component.font_path(index) {
                        Ok(path) => path,
                        Err(error) => {
                            result
                                .diagnostics
                                .push(format!("UI text {}: {error}", component.file_id));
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
                            result.diagnostics.push(format!(
                                "UI text {}: {}: {error}",
                                component.file_id,
                                path.display()
                            ));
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
                            result.diagnostics.push(format!(
                                "UI image {}: could not decode texture {guid}",
                                component.file_id
                            ));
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
        result.diagnostics.push(format!(
            "Canvas::collect kept {} elements; dropped: {} no-node, {} disabled, {} broken-parent-chain, {} unknown-graphic",
            sorted.len(),
            drop_no_node,
            drop_disabled,
            drop_chain,
            drop_graphic
        ));
        sorted.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        result.elements = sorted.into_iter().map(|(_, _, element)| element).collect();
        result
    }
}
