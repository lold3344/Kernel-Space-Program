//! Recovered KSP loading UI backed by the serialized scene and original assets.
use std::{collections::HashSet, path::Path, time::Instant};

use ksp_assets::{
    SceneAssets,
    texture::{Texture, decode_png},
    ui::RectTransformLayout,
};
use ksp_render::overlay::OverlayRect;
use yaml_rust2::Yaml;

use crate::{
    canvas::{Canvas, Element, Graphic},
    tmp,
};

pub struct Loading {
    reference_height: f32,
    screen: i64,
    progress: i64,
    progress_layout: Vec<RectTransformLayout>,
    screen_aspects: Vec<f32>,
    states: Vec<LoadingState>,
    started: Instant,
    fraction: f32,
    title: String,
}

struct LoadingState {
    textures: Vec<usize>,
    fade_in: f32,
    display: f32,
    fade_out: f32,
}

impl Loading {
    pub fn collect(path: &Path, assets: &SceneAssets, canvas: &mut Canvas) -> Result<Self, String> {
        let root = tmp::read(path)?;
        let components = tmp::array(&root, "components")?;
        let component = |id| -> Result<&Yaml, String> {
            components
                .iter()
                .find(|c| c["pathID"].as_i64() == Some(id))
                .map(|c| &c["data"])
                .ok_or_else(|| format!("Loading: missing component {id}"))
        };
        let local = |p: &Yaml| -> Result<i64, String> {
            if p["m_FileID"].as_i64() != Some(0) {
                return Err("Loading: expected local component reference".into());
            }
            p["m_PathID"]
                .as_i64()
                .filter(|id| *id != 0)
                .ok_or_else(|| "Loading: null reference".into())
        };
        let controller = component(206)?;
        let screen = local(&controller["screenImage"])?;
        let progress_owner = local(&component(local(&controller["scrollBar"])?)?["m_GameObject"])?;
        let scaler = component(192)?;
        if scaler["m_UiScaleMode"].as_i64() != Some(1)
            || tmp::scalar(scaler, "m_MatchWidthOrHeight")? != 1.0
            || component(205)?["m_AspectMode"].as_i64() != Some(3)
        {
            return Err("Loading: unsupported scaler or aspect mode".into());
        }
        let reference_height = tmp::scalar(&scaler["m_ReferenceResolution"], "y")? as f32;
        if reference_height <= 0.0 {
            return Err("Loading: invalid reference height".into());
        }
        let canvas_owner = local(&scaler["m_GameObject"])?;
        let mut textures = Vec::new();
        let mut states = Vec::new();
        let mut screen_aspects = Vec::new();
        for state in tmp::array(&root, "screens")? {
            let mut state_textures = Vec::new();
            for png in tmp::array(state, "pngs")? {
                let name = png.as_str().ok_or("Loading: invalid screen image name")?;
                let bytes = std::fs::read(path.with_file_name(name)).map_err(|e| e.to_string())?;
                let texture = decode_png(&bytes).map_err(|e| e.to_string())?;
                screen_aspects.push(texture.width as f32 / texture.height as f32);
                state_textures.push(textures.len());
                textures.push(texture);
            }
            if state_textures.is_empty() {
                return Err("Loading: recovered screen state has no images".into());
            }
            let fade_in = tmp::scalar(state, "fadeInTime")? as f32;
            let display = tmp::scalar(state, "displayTime")? as f32;
            let fade_out = tmp::scalar(state, "fadeOutTime")? as f32;
            if [fade_in, display, fade_out]
                .iter()
                .any(|time| !time.is_finite() || *time < 0.0)
            {
                return Err("Loading: invalid screen state timing".into());
            }
            states.push(LoadingState {
                textures: state_textures,
                fade_in,
                display,
                fade_out,
            });
        }
        if states.is_empty() {
            return Err("Loading: recovered screen states are empty".into());
        }
        let image_refs = tmp::array(&root, "imageReferences")?;
        let mut progress = None;
        let mut progress_rect = None;
        let mut elements = Vec::new();
        for graphic in tmp::array(&root, "graphics")? {
            let id = graphic["component"]
                .as_i64()
                .ok_or("Loading: missing graphic ID")?;
            let data = component(id)?;
            let owner = local(&data["m_GameObject"])?;
            let node = assets
                .graph
                .nodes
                .iter()
                .find(|n| n.game_object_id == owner)
                .ok_or("Loading: graphic owner missing")?;
            if !node.active_in_hierarchy {
                continue;
            }
            let (chain, order) = layout_chain(&assets.graph.nodes, node, canvas_owner)?;
            let png = if id == screen {
                image_refs
                    .iter()
                    .find(|r| r["pathID"].as_i64() == Some(1026))
                    .and_then(|r| r["png"].as_str())
                    .ok_or("Loading: missing screen placeholder")?
            } else {
                graphic["png"].as_str().unwrap_or("")
            };
            let texture = if png.is_empty() {
                Texture {
                    width: 1,
                    height: 1,
                    srgb: true,
                    rgba: vec![255; 4],
                }
            } else {
                let bytes = std::fs::read(path.with_file_name(png)).map_err(|e| e.to_string())?;
                decode_png(&bytes).map_err(|e| e.to_string())?
            };
            let color = ["r", "g", "b", "a"].map(|key| tmp::scalar(&data["m_Color"], key));
            let [r, g, b, a] = color;
            let color = [r? as f32, g? as f32, b? as f32, a? as f32];
            if owner == progress_owner {
                progress = Some(id);
                progress_rect = Some(chain.clone());
            }
            let index = textures.len();
            textures.push(texture);
            let graphic = if id == screen {
                Graphic::LoadingScreen
            } else {
                Graphic::Image(index)
            };
            elements.push((
                order,
                Element {
                    id,
                    parent_chain: chain,
                    graphic,
                    color,
                },
            ));
        }
        for id in [126_i64, 127, 128, 129] {
            let data = component(id)?;
            let owner = local(&data["m_GameObject"])?;
            let Some(node) = assets
                .graph
                .nodes
                .iter()
                .find(|n| n.game_object_id == owner)
            else {
                continue;
            };
            if !node.active_in_hierarchy {
                continue;
            }
            let (chain, order) = layout_chain(&assets.graph.nodes, node, canvas_owner)?;
            let color = ["r", "g", "b", "a"].map(|key| tmp::scalar(&data["m_fontColor"], key));
            let [r, g, b, a] = color;
            let color = [r? as f32, g? as f32, b? as f32, a? as f32];
            let text = data["m_text"].as_str().ok_or("Loading: TMP text missing")?;
            let size = tmp::scalar(data, "m_fontSize")? as f32;
            let mut element = Element {
                id,
                parent_chain: chain,
                graphic: Graphic::Text(text.to_owned(), size, 0),
                color,
            };
            if id == 127 {
                continue;
            }
            if id == 129
                && let Some(layout) = &progress_rect
            {
                element.parent_chain = layout.clone();
            }
            elements.push((order, element));
        }
        elements.sort_by(|a, b| a.0.cmp(&b.0));
        canvas.elements = elements.into_iter().map(|(_, e)| e).collect();
        canvas.textures = textures;
        canvas.diagnostics.push(
            "Loading: original splash states, TMP labels and progress controls recovered".into(),
        );
        Ok(Self {
            reference_height,
            screen,
            progress: progress.ok_or("Loading: missing progress image")?,
            progress_layout: progress_rect.ok_or("Loading: missing progress bounds")?,
            screen_aspects,
            states,
            started: Instant::now(),
            fraction: 0.0,
            title: "Loading".into(),
        })
    }

    pub fn update_progress(&mut self, title: impl Into<String>, fraction: f32) {
        if fraction.is_finite() {
            self.fraction = fraction.clamp(0.0, 1.0);
        }
        self.title = title.into();
    }

    pub fn text(&self, id: i64) -> Option<String> {
        match id {
            126 => Some("Loading KSP".into()),
            127 | 129 => Some(format!("{}  {:.0}%", self.title, self.fraction * 100.0)),
            _ => None,
        }
    }

    pub fn screen(&self) -> (usize, f32, f32) {
        let elapsed = self.started.elapsed().as_secs_f32();
        let mut cursor = 0.0;
        for state in &self.states {
            for &texture in &state.textures {
                let duration = state.fade_in + state.display + state.fade_out;
                if elapsed < cursor + duration {
                    let local = elapsed - cursor;
                    let alpha = if local < state.fade_in {
                        (local / state.fade_in.max(f32::EPSILON)).clamp(0.0, 1.0)
                    } else if local < state.fade_in + state.display {
                        1.0
                    } else {
                        (1.0 - (local - state.fade_in - state.display)
                            / state.fade_out.max(f32::EPSILON))
                        .clamp(0.0, 1.0)
                    };
                    return (texture, alpha, self.screen_aspects[texture]);
                }
                cursor += duration;
            }
        }
        let last = self.states.last().expect("validated non-empty states");
        let texture = *last.textures.last().expect("validated non-empty images");
        (texture, 1.0, self.screen_aspects[texture])
    }

    pub fn rect(&self, element: &Element, w: f32, h: f32) -> OverlayRect {
        let scale = h / self.reference_height;
        let mut r = element.rect(w / scale, self.reference_height);
        r.x *= scale;
        r.y *= scale;
        r.width *= scale;
        r.height *= scale;
        if element.id == self.screen {
            r = OverlayRect {
                x: 0.0,
                y: 0.0,
                width: w,
                height: h,
                ..r
            };
        } else if element.id == self.progress {
            r.width *= self.fraction;
            if self.fraction > 0.0 && r.width < 1.0 {
                r.width = 1.0_f32.min(element.rect(w / scale, self.reference_height).width * scale);
            }
        } else if matches!(element.id, 127 | 129) {
            let bar = Element {
                id: self.progress,
                parent_chain: self.progress_layout.clone(),
                graphic: Graphic::Image(0),
                color: [1.0; 4],
            }
            .rect(w / scale, self.reference_height);
            r.x = bar.x * scale;
            r.y = bar.y * scale;
            r.width = bar.width * scale;
            r.height = bar.height * scale;
        }
        r
    }
}

fn layout_chain<'a>(
    nodes: &'a [ksp_assets::scene_graph::Node],
    mut node: &'a ksp_assets::scene_graph::Node,
    canvas_owner: i64,
) -> Result<(Vec<RectTransformLayout>, Vec<i64>), String> {
    let mut chain = Vec::new();
    let mut order = Vec::new();
    let mut seen = HashSet::new();
    while node.game_object_id != canvas_owner {
        if !seen.insert(node.transform_id) {
            return Err("Loading: layout cycle".into());
        }
        if let Some(rect) = node.rect_transform.as_ref() {
            chain.push(RectTransformLayout::from_yaml(rect)?);
            order.push(rect["m_RootOrder"].as_i64().unwrap_or(0));
        } else if node.parent.is_some() {
            return Err(format!(
                "Loading: missing RectTransform on '{}' (GameObject {}, transform {}, parent {:?})",
                node.name, node.game_object_id, node.transform_id, node.parent
            ));
        } else {
            break;
        }
        node = nodes
            .iter()
            .find(|n| Some(n.transform_id) == node.parent)
            .ok_or("Loading: missing parent")?;
    }
    chain.reverse();
    order.reverse();
    Ok((chain, order))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loading_textures_follow_serialized_states_and_progress_starts_empty() {
        let (Some(root), Some(path)) = (
            ksp_assets::install_root(),
            ksp_assets::recovered_loading_data(),
        ) else {
            return;
        };
        let source = std::fs::read_to_string(root.join("Assets/_Scenes/ksploading.unity")).unwrap();
        let scene =
            ksp_assets::unity::Scene::from_documents(ksp_assets::unity::parse(&source).unwrap())
                .unwrap();
        let assets = SceneAssets::collect(&scene, &Default::default(), |_, _| {}).unwrap();
        let mut canvas = Canvas::default();
        let mut loading = Loading::collect(&path, &assets, &mut canvas).unwrap();
        assert!(!canvas.elements.is_empty());
        assert_eq!(loading.states.len(), 4);
        assert_eq!(loading.states[0].textures.len(), 1);
        assert_eq!(loading.states[1].textures.len(), 1);
        assert_eq!(loading.states[2].textures.len(), 1);
        assert_eq!(loading.states[3].textures.len(), 30);
        let bar = canvas
            .elements
            .iter()
            .find(|e| e.id == loading.progress)
            .unwrap();
        assert_eq!(loading.rect(bar, 1280., 720.).width, 0.);
        loading.update_progress("Loading textures", 0.5);
        assert!(loading.rect(bar, 1280., 720.).width > 0.);
    }
}
