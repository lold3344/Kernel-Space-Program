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

pub(crate) fn windows_font(id: usize) -> Option<std::path::PathBuf> {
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
        // The first cell's outer corner is outside every glyph. Reserve it for solid UI fills.
        let mut rgba = vec![0; width * height * 4];
        rgba[..4].fill(255);
        Ok(Self {
            font,
            pixels: std::cell::RefCell::new(Texture {
                width: width as u32,
                height: height as u32,
                srgb: true,
                rgba,
            }),
            cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            next: std::cell::Cell::new(0),
        })
    }

    pub fn solid_uv(&self) -> [f32; 4] {
        let pixels = self.pixels.borrow();
        let u = 0.5 / pixels.width as f32;
        let v = 0.5 / pixels.height as f32;
        [u, v, u, v]
    }

    pub fn atlas_revision(&self) -> usize {
        self.next.get()
    }

    /// Rasterise a glyph into the atlas on first use, returning its slot.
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
    fn sliced_image_preserves_borders_and_compresses_small_destinations() {
        let raw = yaml_rust2::YamlLoader::load_from_str(
            "m_Type: 1\nrecoveredBorder: {x: 5, y: 3, z: 5, w: 6}\nrecoveredPixelsPerUnit: 100",
        )
        .unwrap();
        let slice = SpriteSlice::read(&raw[0]).unwrap();
        let (x, u) = slice.axis(800., 50, 5., 5.);
        assert_eq!(x, [0., 5., 795., 800.]);
        assert_eq!(u, [0., 0.1, 0.9, 1.]);
        assert_eq!(slice.axis(6., 30, 6., 3.).0, [0., 4., 4., 6.]);
    }

    #[test]
    fn atlas_revision_changes_only_for_new_glyphs() {
        let Some(font) = glyphs() else { return };
        let before = font.atlas_revision();
        text(&font, rect(), "ABA");
        let after = font.atlas_revision();
        assert_eq!(after, before + 2);
        text(&font, rect(), "BA");
        assert_eq!(font.atlas_revision(), after);
        text(&font, rect(), "A\u{410}");
        assert_eq!(font.atlas_revision(), after + 1);
        let atlas = font.pixels.borrow();
        assert_eq!(&atlas.rgba[..4], &[255; 4]);
        let [u, v, _, _] = font.solid_uv();
        assert_eq!(
            [u * atlas.width as f32, v * atlas.height as f32],
            [0.5, 0.5]
        );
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

    fn camera_scene(mode: i64, reference: &str) -> SceneAssets {
        let mut input = SCENE
            .replace(
                "m_Name: ScreenCanvas",
                "m_Name: ScreenCanvas\n  m_Layer: 31",
            )
            .replacen(
                "m_RenderMode: 0",
                &format!("m_RenderMode: {mode}\n  m_Camera: {reference}"),
                1,
            );
        input.push_str(
            r#"--- !u!1 &9
GameObject:
  m_Name: View
  m_IsActive: 1
  m_Component:
  - component: {fileID: 109}
  - component: {fileID: 301}
  - component: {fileID: 302}
--- !u!4 &109
Transform:
  m_GameObject: {fileID: 9}
  m_Father: {fileID: 0}
  m_LocalPosition: {x: 0, y: 0, z: 0}
  m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}
  m_LocalScale: {x: 1, y: 1, z: 1}
"#,
        );
        for (id, mask) in [(301, 1), (302, i32::MIN)] {
            input.push_str(&format!(
                r#"--- !u!20 &{id}
Camera:
  m_GameObject: {{fileID: 9}}
  m_Enabled: 1
  m_CullingMask: {{m_Bits: {mask}}}
  m_ClearFlags: 2
  m_BackGroundColor: {{r: 0, g: 0, b: 0, a: 1}}
  m_Depth: 0
  orthographic: 1
  orthographic size: 5
  field of view: 60
  near clip plane: 0.1
  far clip plane: 100
"#
            ));
        }
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        SceneAssets::collect(&scene, &GuidIndex::default(), |_, _| {}).unwrap()
    }

    fn collected_ids(source: &SceneAssets) -> Vec<i64> {
        Canvas::collect_with_fonts(source, &GuidIndex::default(), [])
            .elements
            .iter()
            .map(|e| e.id)
            .collect()
    }

    #[test]
    fn camera_canvas_uses_only_its_assigned_camera_and_canvas_layer() {
        let masked = camera_scene(1, "{fileID: 301}");
        assert!(collected_ids(&masked).is_empty());
        let mut visible = camera_scene(1, "{fileID: 302}");
        assert_eq!(collected_ids(&visible), [202]);
        visible.cameras[1].enabled = false;
        assert!(collected_ids(&visible).is_empty());
        visible.cameras[1].enabled = true;
        visible.cameras[1].active_in_hierarchy = false;
        assert!(collected_ids(&visible).is_empty());
    }

    #[test]
    fn overlay_and_unassigned_camera_canvases_do_not_require_a_camera() {
        for (mode, reference) in [(0, "{fileID: 301}"), (1, "{fileID: 0}")] {
            let mut source = camera_scene(mode, reference);
            source.cameras.clear();
            assert_eq!(collected_ids(&source), [202]);
        }
        for reference in ["{fileID: 999}", "{fileID: 302, guid: external}"] {
            assert!(collected_ids(&camera_scene(1, reference)).is_empty());
        }
    }

    #[test]
    fn nested_world_canvas_contributes_layout_but_not_the_viewport() {
        let scene = SCENE
            .replace(
                "m_Children: [{fileID: 102}]",
                "m_Children: [{fileID: 102}, {fileID: 107}]",
            )
            .replace(
                "m_GameObject: {fileID: 7}\n  m_Father: {fileID: 0}",
                "m_GameObject: {fileID: 7}\n  m_Father: {fileID: 101}",
            )
            .replace(
                "m_Children: [{fileID: 108}]\n  m_AnchorMin: {x: 0, y: 0}",
                "m_Children: [{fileID: 108}]\n  m_AnchorMin: {x: 0.5, y: 0}",
            );
        let scene = Scene::from_documents(unity::parse(&scene).unwrap()).unwrap();
        let index = GuidIndex::default();
        let source = SceneAssets::collect(&scene, &index, |_, _| {}).unwrap();
        let canvas = Canvas::collect_with_fonts(&source, &index, []);
        let text = canvas.elements.iter().find(|e| e.id == 208).unwrap();
        let layout = |id| {
            let rt = &scene.document(id).unwrap().data["RectTransform"];
            RectTransformLayout::from_yaml(rt).unwrap()
        };
        let nested = layout(107);
        let child = layout(108);
        assert_eq!(nested.anchor_min, [0.5, 0.]);
        assert_eq!(nested.anchor_max, [1., 1.]);
        assert_eq!(child.size_delta, [100., 20.]);
        assert_eq!(child.pivot, [0.5, 0.5]);
        let (w, h) = (800., 600.);
        let bounds = text.rect(w, h);
        // The child stretches across the right half, expanding about its pivot.
        let left = w * nested.anchor_min[0] as f32;
        let dx = child.size_delta[0] as f32;
        let dy = child.size_delta[1] as f32;
        assert_eq!(bounds.x, left - dx * child.pivot[0] as f32);
        assert_eq!(bounds.width, w - left + dx);
        assert_eq!(bounds.y, -dy * (1. - child.pivot[1] as f32));
        assert_eq!(bounds.height, h + dy);
    }

    fn expanded_settings() -> Option<(SceneAssets, GuidIndex)> {
        let root = ksp_assets::install_root()?.join("Assets");
        let input = std::fs::read_to_string(root.join("_Scenes/kspsettings.unity")).unwrap();
        let docs = unity::parse_as(&input, "kspsettings.unity").unwrap();
        let scene = Scene::from_documents(docs).unwrap();
        let index = GuidIndex::scan(root.join("GameObject")).unwrap();
        let scene = ksp_assets::prefab::with_canvas_spawners(&scene, &index).unwrap();
        let source = SceneAssets::try_collect(&scene, &index, |_, graph| {
            let screen = graph.nodes.iter().find(|n| n.name == "Screen").unwrap();
            graph.set_active(screen.game_object_id, true)
        })
        .unwrap();
        Some((source, index))
    }

    #[test]
    fn expanded_settings_buttons_fit_above_bottom_anchor_and_exclude_reset_popup() {
        let Some((source, index)) = expanded_settings() else {
            return;
        };
        let canvas = Canvas::collect(&source, &index);
        let mut ancestors = ["Canvas", "Background", "ActionButtons"].map(|name| {
            let node = source.graph.nodes.iter().find(|n| n.name == name).unwrap();
            RectTransformLayout::from_yaml(node.rect_transform.as_ref().unwrap()).unwrap()
        });
        assert_eq!(ancestors[0].pivot, [0., 1.]);
        assert_eq!(ancestors[2].anchored_position, [10., 30.]);
        assert_eq!(ancestors[2].size_delta, [100., 0.]);
        let names = [
            "ButtonAccept",
            "ButtonApply",
            "ButtonRevert",
            "ButtonCancel",
            "ButtonReset",
        ];
        ancestors[2].size_delta[1] = 140.;
        let buttons: Vec<_> = canvas
            .elements
            .iter()
            .filter(|e| matches!(e.graphic, Graphic::Button { .. }))
            .collect();
        assert_eq!(buttons.len(), names.len(), "{:?}", canvas.diagnostics);
        for ((button, name), y) in buttons
            .iter()
            .zip(names)
            .zip([550., 578., 606., 634., 662.])
        {
            let doc = source.documents.document(button.id).unwrap();
            let owner = source
                .documents
                .resolve_local(&doc.data["MonoBehaviour"]["m_GameObject"])
                .unwrap();
            assert_eq!(owner.data["GameObject"]["m_Name"].as_str(), Some(name));
            let (own, parents) = button.parent_chain.split_last().unwrap();
            assert_eq!(parents, ancestors);
            assert_eq!(own.size_delta, [100., 28.]);
            for (w, h) in [(1280., 720.), (1920., 1080.)] {
                let bounds = button.rect(w, h);
                assert_eq!((bounds.x, bounds.y), (10., y + h - 720.));
                assert_eq!((bounds.width, bounds.height), (100., 28.));
            }
        }
    }

    #[test]
    fn settings_child_text_inherits_layout_after_a_sibling_is_hidden() {
        use yaml_rust2::Yaml;
        let Some((mut source, index)) = expanded_settings() else {
            return;
        };
        let nodes = &source.graph.nodes;
        let apply = nodes.iter().find(|n| n.name == "ButtonApply").unwrap();
        let accept = nodes.iter().find(|n| n.name == "ButtonAccept").unwrap();
        let child = nodes
            .iter()
            .find(|n| n.parent == Some(apply.transform_id))
            .unwrap();
        // Exercise the recovered group's spacing and a TMP child without requiring a sidecar.
        let mut id = None;
        for c in &mut source.ui.components {
            let Some(owner) = &c.game_object else {
                continue;
            };
            let is_text = c.kind == ComponentKind::Text && owner.file_id == child.game_object_id;
            let is_group = c.raw["MonoBehaviour"]["m_Script"]["fileID"].as_i64()
                == Some(1297475563)
                && nodes.iter().any(|n| {
                    n.game_object_id == owner.file_id && Some(n.transform_id) == apply.parent
                });
            if !is_group && !is_text {
                continue;
            }
            let fields = c
                .raw
                .as_mut_hash()
                .unwrap()
                .get_mut(&Yaml::String("MonoBehaviour".into()))
                .unwrap()
                .as_mut_hash()
                .unwrap();
            if is_group {
                fields.insert(Yaml::String("m_Spacing".into()), Yaml::Real("10.0".into()));
            } else {
                fields.insert(Yaml::String("m_text".into()), Yaml::String("test".into()));
                fields.insert(Yaml::String("m_fontSize".into()), Yaml::Integer(16));
                id = Some(c.file_id);
            }
        }
        let id = id.unwrap();
        source
            .graph
            .set_active(accept.game_object_id, false)
            .unwrap();
        let canvas = Canvas::collect(&source, &index);
        let label = canvas.elements.iter().find(|e| e.id == id).unwrap();
        let bounds = label.rect(1280., 720.);
        assert_eq!((bounds.x, bounds.y), (10., 548.));
        assert_eq!((bounds.width, bounds.height), (100., 28.));
        assert_eq!(label.parent_chain[2].size_delta, [100., 142.]);
    }

    #[test]
    fn collect_keeps_only_active_screen_canvas_descendants() {
        let source = assets();
        let canvas = Canvas::collect_with_fonts(&source, &GuidIndex::default(), []);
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
        let canvas = Canvas::collect_with_fonts(&disabled_canvas, &GuidIndex::default(), []);
        assert_eq!(canvas.elements.len(), 1);
        assert!(!canvas.elements.iter().any(|element| element.id == 206));
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use ksp_assets::unity::{self, Scene};
    use std::fmt::Write;

    fn fixture() -> String {
        let mut yaml = String::new();
        for id in 1..=3 {
            let parent = if id == 1 { 0 } else { 101 };
            let children = if id == 1 {
                "[{fileID: 102}, {fileID: 103}]"
            } else {
                "[]"
            };
            let fitter = if id == 1 {
                "\n  - component: {fileID: 301}"
            } else {
                ""
            };
            writeln!(
                yaml,
                r#"--- !u!1 &{id}
GameObject:
  m_Name: Node{id}
  m_IsActive: 1
  m_Component:
  - component: {{fileID: 10{id}}}
  - component: {{fileID: 20{id}}}{fitter}
--- !u!224 &10{id}
RectTransform:
  m_GameObject: {{fileID: {id}}}
  m_Father: {{fileID: {parent}}}
  m_Children: {children}
  m_LocalPosition: {{x: 0, y: 0, z: 0}}
  m_LocalRotation: {{x: 0, y: 0, z: 0, w: 1}}
  m_LocalScale: {{x: 1, y: 1, z: 1}}
  m_AnchorMin: {{x: 0, y: 1}}
  m_AnchorMax: {{x: 0, y: 1}}
  m_AnchoredPosition: {{x: 0, y: 0}}
  m_SizeDelta: {{x: 104, y: 60}}
  m_Pivot: {{x: 0.25, y: 0.75}}"#
            )
            .unwrap();
        }
        for (id, owner, script, fields) in [
            (
                201,
                1,
                -405508275,
                "m_Padding: {m_Left: 7, m_Right: 9, m_Top: 3, m_Bottom: 5}\n  m_Spacing: 4\n  m_ChildAlignment: 4\n  m_ChildForceExpandWidth: 0\n  m_ChildForceExpandHeight: 0",
            ),
            (301, 1, 1741964061, "m_HorizontalFit: 0\n  m_VerticalFit: 0"),
            (
                202,
                2,
                1679637790,
                "m_MinWidth: 10\n  m_PreferredWidth: 20\n  m_MinHeight: 8\n  m_PreferredHeight: 16",
            ),
            (
                203,
                3,
                1679637790,
                "m_MinWidth: 20\n  m_PreferredWidth: 40\n  m_MinHeight: 12\n  m_PreferredHeight: 24",
            ),
        ] {
            writeln!(
                yaml,
                r#"--- !u!114 &{id}
MonoBehaviour:
  m_GameObject: {{fileID: {owner}}}
  m_Enabled: 1
  m_Script: {{guid: d3e719b59ab71ba3f6b398058c866280, fileID: {script}}}
  {fields}"#
            )
            .unwrap();
        }
        yaml
    }

    fn resolve(yaml: &str) -> HashMap<i64, RectTransformLayout> {
        let scene = Scene::from_documents(unity::parse(yaml).unwrap()).unwrap();
        let assets = SceneAssets::collect(&scene, &GuidIndex::default(), |_, _| {}).unwrap();
        let nodes = assets
            .graph
            .nodes
            .iter()
            .map(|n| (n.game_object_id, n))
            .collect();
        fitted_layouts(&assets, &nodes)
    }

    fn bounds(layouts: &HashMap<i64, RectTransformLayout>, child: i64) -> [f64; 4] {
        let size = layouts[&101].size_delta;
        let r = layouts[&child].rect(Rect {
            min: [0.; 2],
            max: size,
        });
        [
            r.min[0],
            size[1] - r.max[1],
            r.max[0] - r.min[0],
            r.max[1] - r.min[1],
        ]
    }

    #[test]
    fn fixed_row_aligns_inside_asymmetric_padding_and_preserves_child_pivots() {
        let layouts = resolve(&fixture());
        assert_eq!(layouts[&102].pivot, [0.25, 0.75]);
        assert_eq!(bounds(&layouts, 102), [19., 21., 20., 16.]);
        assert_eq!(bounds(&layouts, 103), [43., 17., 40., 24.]);
        let right = resolve(&fixture().replace("m_ChildAlignment: 4", "m_ChildAlignment: 8"));
        assert_eq!(bounds(&right, 102), [31., 39., 20., 16.]);
        assert_eq!(bounds(&right, 103), [55., 31., 40., 24.]);
    }

    #[test]
    fn fitter_sums_width_with_one_gap_and_uses_the_tallest_child() {
        let minimum = resolve(&fixture().replace("Fit: 0", "Fit: 1"));
        assert_eq!(minimum[&101].size_delta, [50., 20.]);
        assert_eq!(bounds(&minimum, 102), [7., 3., 10., 12.]);
        assert_eq!(bounds(&minimum, 103), [21., 3., 20., 12.]);
        let preferred = resolve(&fixture().replace("Fit: 0", "Fit: 2"));
        assert_eq!(preferred[&101].size_delta, [80., 32.]);
        assert_eq!(bounds(&preferred, 102), [7., 7., 20., 16.]);
        assert_eq!(bounds(&preferred, 103), [31., 3., 40., 24.]);
    }

    #[test]
    fn inactive_or_ignored_items_do_not_contribute_a_gap_or_height() {
        let yaml = fixture().replace("Fit: 0", "Fit: 2");
        for input in [
            yaml.replace("Node3\n  m_IsActive: 1", "Node3\n  m_IsActive: 0"),
            yaml.replace("m_MinWidth: 20", "m_IgnoreLayout: 1\n  m_MinWidth: 20"),
        ] {
            let layouts = resolve(&input);
            assert!(!layouts.contains_key(&103));
            assert_eq!(layouts[&101].size_delta, [36., 24.]);
            assert_eq!(bounds(&layouts, 102), [7., 3., 20., 16.]);
        }
    }

    #[test]
    fn row_interpolates_to_preferred_before_sharing_surplus_by_weight() {
        let yaml = fixture()
            .replace("m_MinWidth: 10", "m_FlexibleWidth: 1\n  m_MinWidth: 10")
            .replace("m_MinWidth: 20", "m_FlexibleWidth: 3\n  m_MinWidth: 20");
        let narrow = resolve(&yaml.replace("x: 104", "x: 65"));
        assert_eq!(bounds(&narrow, 102), [7., 21., 15., 16.]);
        assert_eq!(bounds(&narrow, 103), [26., 17., 30., 24.]);
        let wide = resolve(&yaml);
        assert_eq!(bounds(&wide, 102), [7., 21., 26., 16.]);
        assert_eq!(bounds(&wide, 103), [37., 17., 58., 24.]);
    }

    #[test]
    fn unsupported_rows_leave_every_serialized_transform_alone() {
        for (field, replacement) in [
            ("m_HorizontalFit: 0", "m_HorizontalFit: 3"),
            ("m_Spacing: 4", "m_Spacing: invalid"),
            ("m_MinHeight: 12", "m_MinHeight: -1"),
            ("m_ChildAlignment: 4", "m_ChildAlignment: 9"),
            ("m_ChildAlignment: 4", "m_ChildControlWidth: 0"),
            ("m_ChildAlignment: 4", "m_ChildScaleHeight: 1"),
            ("m_AnchorMax: {x: 0", "m_AnchorMax: {x: 1"),
            ("fileID: 103}]", "fileID: 102}]"),
        ] {
            assert!(
                resolve(&fixture().replace(field, replacement)).is_empty(),
                "{replacement}"
            );
        }
    }

    #[test]
    fn vertical_minimum_fit_keeps_the_fixed_width_and_stacks_in_order() {
        let yaml = fixture()
            .replace("-405508275", "1297475563")
            .replace("m_VerticalFit: 0", "m_VerticalFit: 1")
            .replace("m_ChildForceExpandWidth: 0", "m_ChildForceExpandWidth: 1");
        let layouts = resolve(&yaml);
        assert_eq!(layouts[&101].size_delta, [104., 32.]);
        assert_eq!(bounds(&layouts, 102), [7., 3., 88., 8.]);
        assert_eq!(bounds(&layouts, 103), [7., 15., 88., 12.]);
    }

    #[test]
    fn vertical_fitter_centers_unexpanded_rows_and_respects_preferred_height() {
        let yaml = fixture().replace("-405508275", "1297475563");
        let minimum = resolve(&yaml.replace("m_VerticalFit: 0", "m_VerticalFit: 1"));
        assert_eq!(minimum[&101].size_delta, [104., 32.]);
        assert_eq!(bounds(&minimum, 102), [41., 3., 20., 8.]);
        assert_eq!(bounds(&minimum, 103), [31., 15., 40., 12.]);
        let preferred = resolve(&yaml.replace("m_VerticalFit: 0", "m_VerticalFit: 2"));
        assert_eq!(preferred[&101].size_delta, [104., 52.]);
        assert_eq!(bounds(&preferred, 102), [41., 3., 20., 16.]);
        assert_eq!(bounds(&preferred, 103), [31., 23., 40., 24.]);
    }

    #[test]
    fn reversed_column_shares_extra_height_by_weight_and_fits_widest_child() {
        let yaml = fixture()
            .replace("-405508275", "1297475563")
            .replace("m_HorizontalFit: 0", "m_HorizontalFit: 2")
            .replace("m_Spacing: 4", "m_ReverseArrangement: 1\n  m_Spacing: 4")
            .replace("m_MinHeight: 8", "m_FlexibleHeight: 1\n  m_MinHeight: 8")
            .replace("m_MinHeight: 12", "m_FlexibleHeight: 3\n  m_MinHeight: 12");
        let layouts = resolve(&yaml);
        assert_eq!(layouts[&101].size_delta, [56., 60.]);
        assert_eq!(bounds(&layouts, 103), [7., 3., 40., 30.]);
        assert_eq!(bounds(&layouts, 102), [17., 37., 20., 18.]);
        let small = resolve(&yaml.replace("y: 60", "y: 42"));
        assert_eq!(bounds(&small, 103), [7., 3., 40., 18.]);
        assert_eq!(bounds(&small, 102), [17., 25., 20., 12.]);
    }
}

pub struct SpriteSlice {
    border: [f32; 4],
    scale: f32,
    fill: bool,
}

impl SpriteSlice {
    fn read(raw: &yaml_rust2::Yaml) -> Option<Self> {
        if raw["m_Type"].as_i64() != Some(1) {
            return None;
        }
        let number = |v: &yaml_rust2::Yaml| {
            v.as_f64()
                .or_else(|| v.as_i64().map(|n| n as f64))
                .map(|n| n as f32)
        };
        let [l, b, r, t] = ["x", "y", "z", "w"].map(|k| number(&raw["recoveredBorder"][k]));
        let border = [l?, b?, r?, t?];
        let ppu = number(&raw["recoveredPixelsPerUnit"])?
            * number(&raw["m_PixelsPerUnitMultiplier"]).unwrap_or(1.);
        let scale = 100. / ppu;
        if !scale.is_finite() || scale <= 0. || border.iter().any(|v| !v.is_finite() || *v < 0.) {
            return None;
        }
        Some(Self {
            border,
            scale,
            fill: raw["m_FillCenter"].as_i64() != Some(0),
        })
    }

    fn axis(&self, extent: f32, pixels: u32, a: f32, b: f32) -> ([f32; 4], [f32; 4]) {
        let pixels = pixels as f32;
        let scale = if a + b > 0. {
            self.scale.min(extent / (a + b))
        } else {
            self.scale
        };
        (
            [0., a * scale, extent - b * scale, extent],
            [0., a / pixels, 1. - b / pixels, 1.],
        )
    }

    pub fn append(
        &self,
        images: &mut Vec<OverlayImage>,
        texture: SceneHandle,
        rect: OverlayRect,
        [width, height]: [u32; 2],
    ) {
        let [left, bottom, right, top] = self.border;
        if rect.width <= 0.
            || rect.height <= 0.
            || left + right > width as f32
            || top + bottom > height as f32
        {
            return;
        }
        let (x, u) = self.axis(rect.width, width, left, right);
        let (y, v) = self.axis(rect.height, height, top, bottom);
        for j in 0..3 {
            for i in 0..3 {
                if (!self.fill && i == 1 && j == 1) || x[i + 1] <= x[i] || y[j + 1] <= y[j] {
                    continue;
                }
                images.push(OverlayImage {
                    texture,
                    rect: OverlayRect {
                        x: rect.x + x[i],
                        y: rect.y + y[j],
                        width: x[i + 1] - x[i],
                        height: y[j + 1] - y[j],
                        ..rect
                    },
                    uv: [u[i], v[j], u[i + 1], v[j + 1]],
                });
            }
        }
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
    pub slices: HashMap<i64, SpriteSlice>,
    pub middle_aligned: std::collections::HashSet<i64>,
    /// Non-fatal UI problems collected during canvas build (4.5: replaces
    /// `eprintln!` on the hot path — the caller surfaces them via LoadEvent).
    pub diagnostics: Vec<String>,
}

const HORIZONTAL_GROUP: i64 = -405508275;
const VERTICAL_GROUP: i64 = 1297475563;
const CONTENT_FITTER: i64 = 1741964061;
const LAYOUT_ELEMENT: i64 = 1679637790;

type LayoutScripts<'a> = HashMap<(i64, i64), &'a yaml_rust2::Yaml>;

fn layout_number(value: &yaml_rust2::Yaml) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|n| n as f64))
        .filter(|n| n.is_finite())
}

fn layout_flag(value: &yaml_rust2::Yaml, default: bool) -> Option<bool> {
    match value {
        yaml_rust2::Yaml::BadValue => Some(default),
        yaml_rust2::Yaml::Integer(0) => Some(false),
        yaml_rust2::Yaml::Integer(1) => Some(true),
        _ => value.as_bool(),
    }
}

struct LayoutItem {
    id: i64,
    layout: RectTransformLayout,
    min: [f64; 2],
    preferred: [f64; 2],
    flexible: [f64; 2],
}

impl LayoutItem {
    fn read(id: i64, raw: &yaml_rust2::Yaml, element: &yaml_rust2::Yaml) -> Option<Self> {
        let axis = |min, preferred, flexible| {
            let min = layout_number(min).filter(|n| *n >= 0.)?;
            let optional = |v: &yaml_rust2::Yaml| {
                if v.is_badvalue() {
                    Some(-1.)
                } else {
                    layout_number(v)
                }
            };
            Some((
                min,
                optional(preferred)?.max(min),
                optional(flexible)?.max(0.),
            ))
        };
        let (w, pw, fw) = axis(
            &element["m_MinWidth"],
            &element["m_PreferredWidth"],
            &element["m_FlexibleWidth"],
        )?;
        let (h, ph, fh) = axis(
            &element["m_MinHeight"],
            &element["m_PreferredHeight"],
            &element["m_FlexibleHeight"],
        )?;
        Some(Self {
            id,
            layout: RectTransformLayout::from_yaml(raw).ok()?,
            min: [w, h],
            preferred: [pw, ph],
            flexible: [fw, fh],
        })
    }
}

// Only commit a group after all participating children have supplied usable sizes.
fn linear_layout(
    assets: &SceneAssets,
    nodes: &HashMap<i64, &ksp_assets::scene_graph::Node>,
    scripts: &LayoutScripts<'_>,
    go: i64,
) -> Option<Vec<(i64, RectTransformLayout)>> {
    let node = nodes.get(&go).filter(|n| n.active_in_hierarchy)?;
    let rt = node.rect_transform.as_ref()?;
    let mut parent = RectTransformLayout::from_yaml(rt).ok()?;
    let (group, main, cross) = match (scripts.get(&(go, HORIZONTAL_GROUP)), scripts.get(&(go, VERTICAL_GROUP))) {
        (Some(group), None) => (group, 0, 1),
        (None, Some(group)) => (group, 1, 0),
        _ => return None,
    };
    if parent.anchor_min != parent.anchor_max
        || !layout_flag(&group["m_ChildControlWidth"], true)?
        || !layout_flag(&group["m_ChildControlHeight"], true)?
        || layout_flag(&group["m_ChildScaleWidth"], false)?
        || layout_flag(&group["m_ChildScaleHeight"], false)?
    {
        return None;
    }
    let expand = [
        layout_flag(&group["m_ChildForceExpandWidth"], true)?,
        layout_flag(&group["m_ChildForceExpandHeight"], true)?,
    ];
    let alignment = match &group["m_ChildAlignment"] {
        yaml_rust2::Yaml::BadValue => 0,
        value => value.as_i64().filter(|n| (0..=8).contains(n))?,
    };
    let align_x = (alignment % 3) as f64 * 0.5;
    let align_y = (alignment / 3) as f64 * 0.5;
    let padding = &group["m_Padding"];
    if !padding.is_badvalue() && padding.as_hash().is_none() {
        return None;
    }
    let offset = |v: &yaml_rust2::Yaml| {
        if v.is_badvalue() {
            Some(0.)
        } else {
            layout_number(v)
        }
    };
    let left = offset(&padding["m_Left"])?;
    let right = offset(&padding["m_Right"])?;
    let top = offset(&padding["m_Top"])?;
    let bottom = offset(&padding["m_Bottom"])?;
    let spacing = offset(&group["m_Spacing"])?;
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Sibling order is serialized independently of document order and file IDs.
    for child in rt["m_Children"].as_vec()? {
        let doc = assets.documents.resolve_local(child)?;
        let raw = &doc.data["RectTransform"];
        let owner = raw["m_GameObject"]["fileID"].as_i64()?;
        let child_node = nodes.get(&owner)?;
        if child_node.parent != Some(node.transform_id) || !seen.insert(doc.file_id) {
            return None;
        }
        if !child_node.active_in_hierarchy {
            continue;
        }
        let element = scripts.get(&(owner, LAYOUT_ELEMENT))?;
        if layout_flag(&element["m_IgnoreLayout"], false)? {
            continue;
        }
        if scripts.contains_key(&(owner, HORIZONTAL_GROUP))
            || scripts.contains_key(&(owner, VERTICAL_GROUP))
        {
            return None;
        }
        let mut item = LayoutItem::read(doc.file_id, raw, element)?;
        if expand[main] {
            item.flexible[main] = item.flexible[main].max(1.);
        }
        items.push(item);
    }
    if items.is_empty() {
        return None;
    }
    if layout_flag(&group["m_ReverseArrangement"], false)? {
        items.reverse();
    }
    let origin = [left, top];
    let opposite = [right, bottom];
    let start = [left + right, top + bottom];
    let available = [parent.size_delta[0] - start[0], parent.size_delta[1] - start[1]];
    let min_cross = items
        .iter()
        .map(|i| start[cross] + i.min[cross])
        .fold(0., f64::max);
    // The cross axis fits the largest child, while the main axis sums every child
    // plus the gaps between them.
    let min = std::array::from_fn(|axis| {
        if axis == main {
            start[axis] + spacing * (items.len() - 1) as f64
                + items.iter().map(|i| i.min[axis]).sum::<f64>()
        } else {
            min_cross
        }
    });
    let preferred = std::array::from_fn(|axis| {
        if axis == main {
            start[axis] + spacing * (items.len() - 1) as f64
                + items.iter().map(|i| i.preferred[axis]).sum::<f64>()
        } else {
            start[axis] + items.iter().map(|i| i.preferred[axis]).fold(0., f64::max)
        }
    });
    if let Some(fitter) = scripts.get(&(go, CONTENT_FITTER)) {
        let fit = |field: &str, original, min, preferred| match fitter[field].as_i64()? {
            0 => Some(original),
            1 => Some(min),
            2 => Some(preferred),
            _ => None,
        };
        parent.size_delta = [
            fit("m_HorizontalFit", parent.size_delta[0], min[0], preferred[0])?,
            fit("m_VerticalFit", parent.size_delta[1], min[1], preferred[1])?,
        ];
    }
    let [width, height] = parent.size_delta;
    if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
        return None;
    }
    // Interpolate minimum to preferred sizes, then share any surplus by weight.
    let fraction = std::array::from_fn(|axis| {
        if preferred[axis] > min[axis] {
            ((parent.size_delta[axis] - min[axis]) / (preferred[axis] - min[axis])).clamp(0., 1.)
        } else {
            0.
        }
    });
    let surplus = (parent.size_delta[main] - preferred[main]).max(0.);
    let weight = items.iter().map(|i| i.flexible[main]).sum::<f64>();
    let align = [align_x, align_y];
    let mut cursor = origin[main]
        + if weight == 0. {
            surplus * align[main]
        } else {
            0.
        };
    let mut result = vec![(node.transform_id, parent)];
    for item in items {
        let mut size = std::array::from_fn(|axis| {
            item.min[axis] + fraction[axis] * (item.preferred[axis] - item.min[axis])
        });
        size[main] += surplus * item.flexible[main] / weight;
        size[cross] = size[cross].clamp(item.min[cross], item.preferred[cross]);
        let cross_offset = origin[cross] + (available[cross] - size[cross]) * align[cross];
        let x = if main == 0 { cursor } else { cross_offset };
        let y = if main == 0 { cross_offset } else { cursor };
        let mut layout = item.layout;
        layout.anchor_min = [0., 1.];
        layout.anchor_max = [0., 1.];
        layout.size_delta = size;
        layout.anchored_position = [x + size[0] * layout.pivot[0], -y - size[1] * (1. - layout.pivot[1])];
        result.push((item.id, layout));
        cursor += size[main] + spacing;
    }
    Some(result)
}

// Resolve driven transforms before walking any graphic's chain.
fn fitted_layouts(
    assets: &SceneAssets,
    nodes: &HashMap<i64, &ksp_assets::scene_graph::Node>,
) -> HashMap<i64, RectTransformLayout> {
    let mut scripts = HashMap::new();
    for component in &assets.ui.components {
        if component.class_id != 114 || component.enabled != Some(true) {
            continue;
        }
        let data = &component.raw["MonoBehaviour"];
        let script = &data["m_Script"];
        if script["guid"].as_str() == Some("d3e719b59ab71ba3f6b398058c866280")
            && let Some(id @ (HORIZONTAL_GROUP | VERTICAL_GROUP | CONTENT_FITTER | LAYOUT_ELEMENT)) =
                script["fileID"].as_i64()
            && let Some(owner) = &component.game_object
        {
            scripts.insert((owner.file_id, id), data);
        }
    }
    let mut layouts = HashMap::new();
    for (&(go, kind), &group) in &scripts {
        if kind == HORIZONTAL_GROUP {
            if let Some(row) = horizontal_layout(assets, nodes, &scripts, go) {
                layouts.extend(row);
            }
            continue;
        }
        // Preserve the fixed-width, minimum-height vertical fitter path.
        if kind != VERTICAL_GROUP {
            continue;
        }
        let Some(fitter) = scripts.get(&(go, CONTENT_FITTER)) else {
            continue;
        };
        if fitter["m_HorizontalFit"].as_i64() != Some(0)
            || fitter["m_VerticalFit"].as_i64() != Some(1)
            || group["m_ChildControlHeight"].as_i64() == Some(0)
            || group["m_ChildControlWidth"].as_i64() == Some(0)
        {
            continue;
        }
        let Some(node) = nodes.get(&go).filter(|n| n.active_in_hierarchy) else {
            continue;
        };
        let Some(rt) = &node.rect_transform else {
            continue;
        };
        let Ok(mut parent) = RectTransformLayout::from_yaml(rt) else {
            continue;
        };
        if parent.anchor_min != parent.anchor_max || parent.size_delta[0] <= 0. {
            continue;
        }
        let number = |v: &yaml_rust2::Yaml| {
            v.as_f64()
                .or_else(|| v.as_i64().map(|n| n as f64))
                .filter(|n| n.is_finite())
        };
        let padding = &group["m_Padding"];
        let [left, right, top, bottom] = ["m_Left", "m_Right", "m_Top", "m_Bottom"]
            .map(|key| number(&padding[key]).unwrap_or(0.));
        let spacing = number(&group["m_Spacing"]).unwrap_or(0.);
        let width = parent.size_delta[0] - left - right;
        // A missing layout input makes the entire fit indeterminate, not a zero-height row.
        let fit = || {
            let mut rows = Vec::new();
            let mut cursor = top;
            for child in rt["m_Children"].as_vec()? {
                let doc = assets.documents.resolve_local(child)?;
                let raw = &doc.data["RectTransform"];
                let owner = raw["m_GameObject"]["fileID"].as_i64()?;
                if !nodes.get(&owner)?.active_in_hierarchy {
                    continue;
                }
                let element = scripts.get(&(owner, LAYOUT_ELEMENT))?;
                if element["m_IgnoreLayout"].as_i64() == Some(1) {
                    continue;
                }
                let height = number(&element["m_MinHeight"]).filter(|h| *h >= 0.)?;
                let min_width = number(&element["m_MinWidth"]).filter(|w| *w >= 0.)?;
                let mut row = RectTransformLayout::from_yaml(raw).ok()?;
                if !rows.is_empty() {
                    cursor += spacing;
                }
                row.anchor_min = [0., 1.];
                row.anchor_max = [0., 1.];
                row.size_delta = [width.max(min_width), height];
                row.anchored_position = [
                    left + row.size_delta[0] * row.pivot[0],
                    -cursor - height * (1. - row.pivot[1]),
                ];
                rows.push((doc.file_id, row));
                cursor += height;
            }
            Some((cursor + bottom, rows))
        };
        if let Some((height, rows)) = fit()
            && !rows.is_empty()
        {
            parent.size_delta[1] = height;
            layouts.insert(node.transform_id, parent);
            layouts.extend(rows);
        }
    }
    layouts
}

fn camera_sees_canvas(
    reference: &yaml_rust2::Yaml,
    layer: u8,
    cameras: &[ksp_assets::scene_graph::Camera],
) -> bool {
    // An unassigned screen camera falls back to overlay. Never resolve an
    // external or dangling reference against an unrelated local camera.
    if reference.is_badvalue() {
        return true;
    }
    if !reference["guid"].is_badvalue() {
        return false;
    }
    match reference["fileID"].as_i64() {
        Some(0) => true,
        Some(id) => cameras.iter().any(|camera| {
            camera.component_id == id
                && camera.enabled
                && camera.active_in_hierarchy
                && camera.culling_mask & (1_u32 << layer) != 0
        }),
        None => false,
    }
}

impl Canvas {
    pub fn collect(assets: &SceneAssets, index: &GuidIndex) -> Self {
        Self::collect_with_fonts(
            assets,
            index,
            [ksp_font(), windows_font(0), windows_font(2)],
        )
    }

    fn collect_with_fonts(
        assets: &SceneAssets,
        index: &GuidIndex,
        candidates: impl IntoIterator<Item = Option<std::path::PathBuf>>,
    ) -> Self {
        let mut result = Self::default();
        // Ensure at least one font is available: TMP and Unity text always
        // end up on the same atlas; the KSP bundled Calibri covers most
        // serialized references, with Windows system fonts as fallback.
        let mut font_idx = None;
        for candidate in candidates {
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

        enum CanvasTarget {
            Hidden,
            World,
            Screen(i64),
        }
        let canvases: HashMap<_, _> = assets
            .ui
            .components
            .iter()
            .filter(|c| c.kind == ComponentKind::Canvas)
            .filter_map(|c| {
                let raw = &c.raw["Canvas"];
                let go_id = c.game_object.as_ref()?.file_id;
                let node = nodes.get(&go_id)?;
                let target = if c.enabled != Some(true) || !node.active_in_hierarchy {
                    CanvasTarget::Hidden
                } else if raw["m_RenderMode"].as_i64() == Some(2) {
                    CanvasTarget::World
                } else if raw["m_RenderMode"].as_i64() == Some(1)
                    && !camera_sees_canvas(&raw["m_Camera"], node.layer, &assets.cameras)
                {
                    result.diagnostics.push(format!(
                        "Canvas {} culled by camera binding on layer {}",
                        c.file_id, node.layer
                    ));
                    CanvasTarget::Hidden
                } else {
                    CanvasTarget::Screen(raw["m_SortingOrder"].as_i64().unwrap_or(0))
                };
                Some((go_id, target))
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

        let fitted = fitted_layouts(assets, &nodes);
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
        'graphics: for component in &assets.ui.components {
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
                let parent = rt["m_Father"]["fileID"].as_i64().filter(|id| *id != 0);
                match canvases.get(go) {
                    Some(CanvasTarget::Hidden) => {
                        drop_disabled += 1;
                        continue 'graphics;
                    }
                    Some(CanvasTarget::Screen(sort)) => break Some(*sort),
                    Some(CanvasTarget::World) if parent.is_none() => {
                        if component.kind == ComponentKind::Text {
                            result.diagnostics.push(format!(
                                "UI text {}: unsupported root World Space Canvas {}",
                                component.file_id, go
                            ));
                        }
                        break None;
                    }
                    // Nested world canvases contribute layout, not a viewport.
                    Some(CanvasTarget::World) | None => {}
                }
                // Collect layout only from RectTransform; plain Transform is pass-through.
                if *is_rect
                    && let Some(layout) = fitted
                        .get(&rt_id)
                        .copied()
                        .or_else(|| RectTransformLayout::from_yaml(rt).ok())
                {
                    chain.push(layout);
                    order.push(rt["m_RootOrder"].as_i64().unwrap_or(0));
                }
                // Move to parent transform (any type).
                current_rt = parent;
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
                    if raw["m_textAlignment"]
                        .as_i64()
                        .is_some_and(|flags| flags & 0x200 != 0)
                    {
                        result.middle_aligned.insert(component.file_id);
                    }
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
                    let sprite = raw["recoveredSprite"].as_str().filter(|s| {
                        s.ends_with(".png")
                            && Path::new(s).file_name().and_then(|n| n.to_str()) == Some(*s)
                    });
                    let Some(guid) = sprite.or_else(|| r["guid"].as_str()) else {
                        continue;
                    };
                    let id = (guid, r["fileID"].as_i64().unwrap_or(0));
                    let texture = if let Some(&texture) = textures.get(&id) {
                        texture
                    } else {
                        let path = if let Some(name) = sprite {
                            std::env::var_os("KSP_SETTINGS_DATA")
                                .map(std::path::PathBuf::from)
                                .unwrap_or_else(|| {
                                    std::env::temp_dir()
                                        .join("opencode/ksp_settings_recovery/settings.json")
                                })
                                .parent()
                                .map(|folder| folder.join(name))
                        } else {
                            index.resolve(guid).map(Path::to_owned)
                        };
                        let decoded = path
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
                    if let Some(slice) = SpriteSlice::read(raw) {
                        result.slices.insert(component.file_id, slice);
                    }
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
