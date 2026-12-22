use std::{collections::HashMap, path::Path};

fn ksp_font() -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(r"C:\MGames\In Development\Kerbal Space Program\Assets\Font");
    [
        root.join("calibrib.ttf"),
        root.join("calibri.ttf"),
        root.join("arial.ttf"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

fn windows_font(id: usize) -> Option<std::path::PathBuf> {
    let windir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let candidates = [
        windir.join("Fonts").join("segoeui.ttf"),
        windir.join("Fonts").join("calibri.ttf"),
        windir.join("Fonts").join("arial.ttf"),
    ];
    candidates.get(id).filter(|p| p.is_file()).cloned()
}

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
        let line = self.font.horizontal_line_metrics(SIZE);
        let line_height = line
            .map(|metrics| metrics.new_line_size)
            .filter(|height| height.is_finite() && *height > 0.0)
            .unwrap_or(SIZE);
        let scale = (rect.height / line_height).min(rect.width / advance);
        let mut x = rect.x + (rect.width - advance * scale) * 0.5;
        let ascent = line.map_or(SIZE, |metrics| metrics.ascent);
        let baseline = rect.y + (rect.height - line_height * scale) * 0.5 + ascent * scale;
        for &c in &chars {
            let Some((i, m)) = self.slot(c) else { continue };
            let (u, v) = (
                (i % ATLAS_COLS * CELL + 1) as f32,
                (i / ATLAS_COLS * CELL + 1) as f32,
            );
            let (w, h) = (m.width.min(CELL - 2) as f32, m.height.min(CELL - 2) as f32);
            if w > 0. && h > 0. {
                let y = baseline - m.ymin as f32 * scale;
                out.push(OverlayImage {
                    texture,
                    rect: OverlayRect {
                        x: x + m.xmin as f32 * scale,
                        y: y - h * scale,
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

#[cfg(test)]
mod glyph_tests {
    use super::*;

    fn glyphs() -> Option<Glyphs> {
        let path = ksp_font().or_else(|| (0..3).find_map(windows_font));
        let Some(path) = path else {
            eprintln!("skipping glyph test: no installed test font");
            return None;
        };
        Some(Glyphs::load(&path).unwrap())
    }

    fn rect() -> OverlayRect {
        OverlayRect {
            x: 13.0,
            y: 29.0,
            width: 600.0,
            height: 48.0,
            color: [1.0; 4],
        }
    }

    fn text(font: &Glyphs, rect: OverlayRect, value: &str) -> Vec<OverlayImage> {
        // Both fields are integers; the handle is only copied, never submitted to a GPU.
        let texture = unsafe { std::mem::zeroed::<SceneHandle>() };
        let mut images = Vec::new();
        font.text(&mut images, texture, rect, value);
        images
    }

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
    }

    #[test]
    fn glyph_uvs_preserve_fontdue_rows_across_atlas_cells() {
        let Some(font) = glyphs() else { return };
        for c in "0123456789!@#$%^".chars() {
            font.slot(c);
        }
        let images = text(&font, rect(), "Fxg");
        assert_eq!(images.len(), 3);
        let mut asymmetric = false;
        for (image, c) in images.iter().zip("Fxg".chars()) {
            let (slot, metrics) = font.slot(c).unwrap();
            assert!(
                slot >= ATLAS_COLS,
                "test glyph {c} should occupy atlas row 1 or later"
            );
            let (_, bitmap) = font.font.rasterize(c, SIZE);
            let atlas = font.pixels.borrow();
            let width = metrics.width.min(CELL - 2);
            let height = metrics.height.min(CELL - 2);
            for row in 0..height {
                for col in 0..width {
                    let s = (col as f32 + 0.5) / width as f32;
                    let t = (row as f32 + 0.5) / height as f32;
                    let u = image.uv[0] + s * (image.uv[2] - image.uv[0]);
                    let v = image.uv[1] + t * (image.uv[3] - image.uv[1]);
                    let x = (u * atlas.width as f32).floor() as usize;
                    let y = (v * atlas.height as f32).floor() as usize;
                    let alpha = atlas.rgba[(y * atlas.width as usize + x) * 4 + 3];
                    assert_eq!(
                        alpha,
                        bitmap[row * metrics.width + col],
                        "{c} at {col},{row}"
                    );
                    asymmetric |= bitmap[row * metrics.width + col]
                        != bitmap[(height - 1 - row) * metrics.width + col];
                }
            }
        }
        assert!(
            asymmetric,
            "fixture must distinguish upright and vertically flipped glyphs"
        );
    }

    #[test]
    fn capitals_x_height_and_descenders_share_a_font_metrics_baseline() {
        let Some(font) = glyphs() else { return };
        let bounds = rect();
        let images = text(&font, bounds, "Hxg");
        assert_eq!(images.len(), 3);
        let line = font.font.horizontal_line_metrics(SIZE).unwrap();
        let scale = bounds.height / line.new_line_size;
        let expected_baseline = bounds.y + line.ascent * scale;
        for (image, c) in images.iter().zip("Hxg".chars()) {
            let (_, metrics) = font.slot(c).unwrap();
            close(image.rect.height / metrics.height as f32, scale);
            let baseline = image.rect.y + image.rect.height + metrics.ymin as f32 * scale;
            close(baseline, expected_baseline);
        }
        assert!(images[0].rect.y < images[1].rect.y);
        assert!(images[2].rect.y + images[2].rect.height > expected_baseline);
        assert!(images[0].rect.y >= bounds.y - scale);
        assert!(images[2].rect.y + images[2].rect.height <= bounds.y + bounds.height + scale);
    }

    #[test]
    fn width_fitting_keeps_the_line_centered_and_grows_the_output() {
        let Some(font) = glyphs() else { return };
        let bounds = OverlayRect {
            width: 20.0,
            ..rect()
        };
        let images = text(&font, bounds, "HxgHxgHxg");
        assert_eq!(images.len(), 9);
        let line = font.font.horizontal_line_metrics(SIZE).unwrap();
        let (_, metrics) = font.slot('H').unwrap();
        let scale = images[0].rect.height / metrics.height as f32;
        assert!(scale < bounds.height / line.new_line_size);
        let baseline = images[0].rect.y + images[0].rect.height + metrics.ymin as f32 * scale;
        let top = baseline - line.ascent * scale;
        let bottom = top + line.new_line_size * scale;
        close((top + bottom) * 0.5, bounds.y + bounds.height * 0.5);
    }
}

#[cfg(test)]
mod collect_tests {
    use super::*;
    use ksp_assets::unity::{self, Scene};

    const SCENE: &str = r#"
--- !u!1 &1
GameObject:
  m_Component:
  - component: {fileID: 101}
  - component: {fileID: 201}
  m_Name: ScreenCanvas
  m_IsActive: 1
--- !u!223 &201
Canvas:
  m_GameObject: {fileID: 1}
  m_Enabled: 1
  m_RenderMode: 0
  m_SortingOrder: 4
--- !u!224 &101
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 1}
  m_Father: {fileID: 0}
  m_Children: [{fileID: 102}]
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 0, y: 0}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!1 &2
GameObject:
  m_Component:
  - component: {fileID: 102}
  - component: {fileID: 202}
  m_Name: ScreenText
  m_IsActive: 1
--- !u!224 &102
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 2}
  m_Father: {fileID: 101}
  m_Children: []
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 0, y: 0}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!114 &202
MonoBehaviour:
  m_GameObject: {fileID: 2}
  m_Enabled: 1
  m_Script: {fileID: 1, guid: screen-text, type: 3}
  m_Text: screen
  m_fontSize: 24
  m_Color: {r: 1, g: 1, b: 1, a: 1}
--- !u!1 &3
GameObject:
  m_Component:
  - component: {fileID: 103}
  - component: {fileID: 203}
  m_Name: WorldTMP
  m_IsActive: 1
--- !u!224 &103
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 3}
  m_Father: {fileID: 0}
  m_Children: []
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 100, y: 20}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!114 &203
MonoBehaviour:
  m_GameObject: {fileID: 3}
  m_Enabled: 1
  m_Script: {fileID: 1, guid: 6b73cf5b252fff5c70539651283ec326, type: 3}
  m_Text: world
  m_fontSize: 24
--- !u!1 &4
GameObject:
  m_Component:
  - component: {fileID: 104}
  - component: {fileID: 204}
  m_Name: WorldButton
  m_IsActive: 1
--- !u!224 &104
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 4}
  m_Father: {fileID: 0}
  m_Children: []
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 100, y: 20}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!114 &204
MonoBehaviour:
  m_GameObject: {fileID: 4}
  m_Enabled: 1
  m_Script: {fileID: 1, guid: 961daef4ca694f094c5139b92f869edb, type: 3}
--- !u!1 &5
GameObject:
  m_Component:
  - component: {fileID: 105}
  - component: {fileID: 205}
  m_Name: DisabledCanvas
  m_IsActive: 0
--- !u!223 &205
Canvas:
  m_GameObject: {fileID: 5}
  m_Enabled: 1
  m_RenderMode: 0
  m_SortingOrder: 5
--- !u!224 &105
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 5}
  m_Father: {fileID: 0}
  m_Children: [{fileID: 106}]
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 0, y: 0}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!1 &6
GameObject:
  m_Component:
  - component: {fileID: 106}
  - component: {fileID: 206}
  m_Name: DisabledText
  m_IsActive: 1
--- !u!224 &106
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 6}
  m_Father: {fileID: 105}
  m_Children: []
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 0, y: 0}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!114 &206
MonoBehaviour:
  m_GameObject: {fileID: 6}
  m_Enabled: 1
  m_Script: {fileID: 1, guid: disabled-text, type: 3}
  m_Text: disabled
  m_fontSize: 24
--- !u!1 &7
GameObject:
  m_Component:
  - component: {fileID: 107}
  - component: {fileID: 207}
  m_Name: WorldCanvas
  m_IsActive: 1
--- !u!223 &207
Canvas:
  m_GameObject: {fileID: 7}
  m_Enabled: 1
  m_RenderMode: 2
  m_SortingOrder: 6
--- !u!224 &107
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 7}
  m_Father: {fileID: 0}
  m_Children: [{fileID: 108}]
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 0, y: 0}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!1 &8
GameObject:
  m_Component:
  - component: {fileID: 108}
  - component: {fileID: 208}
  m_Name: WorldCanvasText
  m_IsActive: 1
--- !u!224 &108
RectTransform:
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
  m_GameObject: {fileID: 8}
  m_Father: {fileID: 107}
  m_Children: []
  m_AnchorMin: {x: 0, y: 0}
  m_AnchorMax: {x: 1, y: 1}
  m_AnchoredPosition: {x: 0, y: 0}
  m_SizeDelta: {x: 100, y: 20}
  m_Pivot: {x: 0.5, y: 0.5}
--- !u!114 &208
MonoBehaviour:
  m_GameObject: {fileID: 8}
  m_Enabled: 1
  m_Script: {fileID: 1, guid: screen-text, type: 3}
  m_Text: should-not-fall-through
  m_fontSize: 24
"#;

    fn assets() -> ksp_assets::SceneAssets {
        let documents = Scene::from_documents(unity::parse(SCENE).unwrap()).unwrap();
        SceneAssets::collect(&documents, &GuidIndex::default(), |_, _| {}).unwrap()
    }

    #[test]
    fn collect_keeps_only_active_screen_canvas_descendants() {
        let source = assets();
        let canvas = Canvas::collect(&source, &GuidIndex::default());
        assert_eq!(canvas.elements.len(), 1);
        assert!(
            matches!(canvas.elements[0].graphic, Graphic::Text(ref text, _, _) if text == "screen")
        );
        assert_eq!(canvas.elements[0].id, 202);
        assert!(!canvas.elements.iter().any(|element| element.id == 203));
        assert!(!canvas.elements.iter().any(|element| element.id == 204));
        assert!(!canvas.elements.iter().any(|element| element.id == 206));

        let mut disabled_canvas = assets();
        disabled_canvas.graph.set_active(5, true).unwrap();
        disabled_canvas
            .ui
            .components
            .iter_mut()
            .find(|component| component.file_id == 205)
            .unwrap()
            .enabled = Some(false);
        let canvas = Canvas::collect(&disabled_canvas, &ksp_assets::guid::GuidIndex::default());
        assert_eq!(canvas.elements.len(), 1);
        assert!(!canvas.elements.iter().any(|element| element.id == 206));
    }
}

pub enum Graphic {
    Image(usize),
    LoadingScreen,
    Text(String, f32, usize),
    Button {
        target: Option<i64>,
        method: Option<String>,
        label: String,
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
        // Ensure at least one font is available: TMP and Unity text always
        // end up on the same atlas; the KSP bundled Calibri covers most
        // serialized references, with Windows system fonts as fallback.
        let mut font_idx = None;
        for candidate in [ksp_font(), windows_font(0), windows_font(2)] {
            if let Some(path) = candidate
                && let Ok(glyphs) = Glyphs::load(&path)
            {
                result.fonts.push(glyphs);
                font_idx = Some(result.fonts.len() - 1);
                result
                    .diagnostics
                    .push(format!("font: using {}", path.display()));
                break;
            }
        }
        result.diagnostics.push(match font_idx {
            Some(i) => format!("font atlas {i} ready"),
            None => "no font available — all text elements will be dropped".to_string(),
        });
        let default_font = font_idx.unwrap_or(0);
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

        let nodes: HashMap<_, _> = assets
            .graph
            .nodes
            .iter()
            .map(|node| (node.game_object_id, node))
            .collect();

        // Canvas map: GameObject file_id → (enabled and active, is_world_space, sort_order).
        let canvases: HashMap<_, _> = assets
            .ui
            .components
            .iter()
            .filter(|c| c.kind == ComponentKind::Canvas)
            .filter_map(|c| {
                let raw = &c.raw["Canvas"];
                let go_id = c.game_object.as_ref()?.file_id;
                Some((
                    go_id,
                    (
                        c.enabled == Some(true)
                            && nodes
                                .get(&go_id)
                                .is_some_and(|node| node.active_in_hierarchy),
                        raw["m_RenderMode"].as_i64() == Some(2),
                        raw["m_SortingOrder"].as_i64().unwrap_or(0),
                    ),
                ))
            })
            .collect();

        // Transform lookup by file_id: both Transform (4) and RectTransform (224).
        // The hierarchy walks through both; only RectTransform contributes layout.
        let transforms: HashMap<i64, (bool, &yaml_rust2::Yaml)> = assets
            .documents
            .documents()
            .iter()
            .filter(|d| d.class_id == 4 || d.class_id == 224)
            .map(|d| {
                let is_rect = d.class_id == 224;
                let key = if is_rect {
                    "RectTransform"
                } else {
                    "Transform"
                };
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
                let key = if d.class_id == 4 {
                    "Transform"
                } else {
                    "RectTransform"
                };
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

        // Track what component kinds we're dropping as "unknown-graphic" to
        // diagnose whether we're missing Text/Button/Image in the scene.
        let mut unknown_kinds: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for component in &assets.ui.components {
            // Skip non-graphic components (CanvasRenderer, layout helpers,
            // event handlers). Only Text/Button/Image/RawImage produce pixels.
            if !matches!(
                component.kind,
                ComponentKind::Text
                    | ComponentKind::Button
                    | ComponentKind::Image
                    | ComponentKind::RawImage
            ) {
                continue;
            }
            let Some(go_id) = component.game_object.as_ref().map(|r| r.file_id) else {
                drop_no_node += 1;
                continue;
            };
            let Some(node) = nodes.get(&go_id) else {
                drop_no_node += 1;
                continue;
            };
            if !node.active_in_hierarchy {
                drop_disabled += 1;
                continue;
            }
            // `enabled == None` means the component has no m_Enabled field
            // serialised (older prefabs omit it); Unity treats that as "on".
            // `Some(false)` is the only true-disable.
            let disabled = matches!(component.enabled, Some(false));
            if disabled {
                drop_disabled += 1;
                continue;
            }
            let raw = &component.raw["MonoBehaviour"];
            // 3D TMP and TextProButton3D belong to the world-text path, not screen UI.
            if matches!(
                raw["m_Script"]["guid"].as_str(),
                Some("6b73cf5b252fff5c70539651283ec326" | "961daef4ca694f094c5139b92f869edb")
            ) {
                continue;
            }

            // Walk up RectTransform hierarchy via m_Father, starting from the
            // GameObject's RectTransform. Collect layout until a Canvas is hit.
            let mut chain = Vec::new();
            let mut order = Vec::new();
            let mut current_rt = go_to_rect.get(&go_id).copied();
            let mut visited = std::collections::HashSet::new();
            let canvas_order = loop {
                let Some(rt_id) = current_rt else {
                    break None;
                };
                if !visited.insert(rt_id) {
                    break None;
                }
                let Some((is_rect, rt)) = transforms.get(&rt_id) else {
                    break None;
                };
                let Some(go) = transform_owner.get(&rt_id) else {
                    break None;
                };
                if !nodes
                    .get(go)
                    .is_some_and(|node| node.transform_id == rt_id && node.active_in_hierarchy)
                {
                    break None;
                }
                if let Some(&(enabled, world, sort)) = canvases.get(go) {
                    if !enabled {
                        break None;
                    }
                    if !world {
                        break Some(sort);
                    }
                    // A nested world-space Canvas can still be a layout group
                    // inside a screen-space Canvas. Continue to its parent so
                    // the enclosing screen Canvas owns the final viewport.
                    if let Some(parent) = rt["m_Father"]["fileID"].as_i64().filter(|id| *id != 0) {
                        current_rt = Some(parent);
                        continue;
                    }
                    if component.kind == ComponentKind::Text {
                        result.diagnostics.push(format!(
                            "UI text {}: unsupported root World Space Canvas {}",
                            component.file_id, go
                        ));
                    }
                    break None;
                }
                // Collect layout only from RectTransform; plain Transform is pass-through.
                if *is_rect && let Ok(layout) = RectTransformLayout::from_yaml(rt) {
                    chain.push(layout);
                    order.push(rt["m_RootOrder"].as_i64().unwrap_or(0));
                }
                // Move to parent transform (any type).
                current_rt = rt["m_Father"]["fileID"].as_i64().filter(|id| *id != 0);
            };
            let Some(canvas_order) = canvas_order else {
                drop_chain += 1;
                if drop_chain <= 3 {
                    let mut trace = format!(
                        "UI {} (kind {:?}) chain broken:",
                        component.file_id, component.kind
                    );
                    let mut rt = go_to_rect.get(&go_id).copied();
                    for _ in 0..10 {
                        let Some(id) = rt else {
                            trace.push_str(" → [no rt]");
                            break;
                        };
                        trace.push_str(&format!(" → t:{id}"));
                        match transforms.get(&id) {
                            None => {
                                trace.push_str("[missing]");
                                break;
                            }
                            Some((is_rect, r)) => {
                                let father = r["m_Father"]["fileID"].as_i64().unwrap_or(0);
                                trace.push_str(&format!(
                                    "({}father:{father})",
                                    if *is_rect { "R," } else { "" }
                                ));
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
                        result.diagnostics.push(format!(
                            "UI text {}: no serialized string",
                            component.file_id
                        ));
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
                    let font = match component.font_path(index) {
                        Ok(path) => match fonts.get(path) {
                            Some(&id) => id,
                            None => match Glyphs::load(path) {
                                Ok(glyphs) => {
                                    result.fonts.push(glyphs);
                                    let id = result.fonts.len() - 1;
                                    fonts.insert(path.to_owned(), id);
                                    id
                                }
                                Err(error) => {
                                    result.diagnostics.push(format!(
                                        "UI text {}: {}: {error}",
                                        component.file_id,
                                        path.display()
                                    ));
                                    continue;
                                }
                            },
                        },
                        Err(_) => default_font,
                    };
                    Graphic::Text(text.to_owned(), size as f32, font)
                }
                ComponentKind::Button => {
                    let interactable = raw["m_Interactable"].as_i64() != Some(0);
                    if !interactable && raw["m_Navigation"].is_badvalue() {
                        // Legacy buttons may not have m_Interactable serialised;
                        // use the absence of m_Navigation as a heuristic for
                        // "truly disabled in this scene" (Unity marks them so).
                    }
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
                        label: String::new(),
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
                    // Log the script GUID and component id for the first few.
                    let guid = component.raw["MonoBehaviour"]["m_Script"]["guid"]
                        .as_str()
                        .unwrap_or("no-guid");
                    let file_id = component.raw["MonoBehaviour"]["m_Script"]["fileID"]
                        .as_i64()
                        .unwrap_or(0);
                    *unknown_kinds
                        .entry(format!("{guid}/{file_id}"))
                        .or_insert(0) += 1;
                    if drop_graphic <= 4 {
                        result.diagnostics.push(format!(
                            "  unknown-graphic sample: component {} kind {:?} guid {} fileID {}",
                            component.file_id, component.kind, guid, file_id
                        ));
                    }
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
        // Dump the top kinds so we can classify them.
        let mut kinds: Vec<_> = unknown_kinds.into_iter().collect();
        kinds.sort_by_key(|b| std::cmp::Reverse(b.1));
        for (guid, count) in kinds.iter().take(12) {
            result
                .diagnostics
                .push(format!("  unknown-graphic: {count}x {guid}"));
        }
        sorted.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        result.elements = sorted.into_iter().map(|(_, _, element)| element).collect();
        result
    }
}
