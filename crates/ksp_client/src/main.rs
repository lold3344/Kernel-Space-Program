mod camera;
mod canvas;
mod credits;
mod cutscene;
#[allow(dead_code)]
mod editor_scene;
mod ksp_install;
mod loading;
mod menu;
mod prepare;
mod runtime;
mod save_browser;
mod scene_bind;
mod settings_scene;
mod space_center_scene;
mod tmp;
#[allow(dead_code)]
mod tracking_station;
mod unity_host;

use std::{
    path::Path,
    sync::{Arc, OnceLock},
    time::Instant,
};

use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    scene_graph::{Camera, SceneGraph},
    scene_meshes::SceneMeshes,
    unity::Scene,
};
use ksp_render::{
    overlay::{OverlayImage, OverlayRect},
    window::{CameraDraws, Draw, FrameStatus, SceneHandle, WindowDevice},
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

const ROTATO_GUID: &str = "467fc36737e08a564fe92596e3cda79b";
const MAIN_MENU_ENV_GUID: &str = "d981c5578599edd6e4c118844d28a503";
const FIXED_STEP: f64 = 0.02;
const WINDOW_TITLE: &str = "Kernel Space Program";
static GUID_INDEX: OnceLock<Arc<GuidIndex>> = OnceLock::new();

fn recovery_path(key: &str, relative: &str) -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os(key) {
        return Some(path.into());
    }
    let path = std::env::temp_dir().join("opencode").join(relative);
    path.is_file().then_some(path)
}

fn load_window_icon() -> Option<winit::window::Icon> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("KernelSpaceProgram.ico");
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 22 || bytes[0..4] != [0, 0, 1, 0] {
        return None;
    }
    let entry_width = if bytes[6] == 0 {
        256
    } else {
        u32::from(bytes[6])
    };
    let entry_height = if bytes[7] == 0 {
        256
    } else {
        u32::from(bytes[7])
    };
    let bit_count = u16::from_le_bytes([bytes[12], bytes[13]]);
    let image_size = u32::from_le_bytes(bytes[14..18].try_into().ok()?) as usize;
    let image_offset = u32::from_le_bytes(bytes[18..22].try_into().ok()?) as usize;
    if bit_count != 32 || image_offset.checked_add(image_size)? > bytes.len() {
        return None;
    }
    let dib = &bytes[image_offset..image_offset + image_size];
    if dib.len() < 40 {
        return None;
    }
    let dib_width = i32::from_le_bytes(dib[4..8].try_into().ok()?) as usize;
    let dib_height = i32::from_le_bytes(dib[8..12].try_into().ok()?).unsigned_abs() as usize / 2;
    let source_width = (entry_width as usize).min(dib_width);
    let source_height = (entry_height as usize).min(dib_height);
    let canvas = source_width.max(source_height);
    let pixel_offset = 40usize;
    let stride = dib_width.checked_mul(4)?;
    let mut rgba = vec![0; canvas.checked_mul(canvas)?.checked_mul(4)?];
    let x_offset = (canvas - source_width) / 2;
    let y_offset = (canvas - source_height) / 2;
    for y in 0..source_height {
        let source_y = source_height - 1 - y;
        let source = pixel_offset.checked_add(source_y.checked_mul(stride)?)?;
        let source_end = source.checked_add(source_width.checked_mul(4)?)?;
        let row = dib.get(source..source_end)?;
        for x in 0..source_width {
            let src = x * 4;
            let dst = ((y + y_offset) * canvas + x + x_offset) * 4;
            rgba[dst..dst + 4].copy_from_slice(&[
                row[src + 2],
                row[src + 1],
                row[src],
                row[src + 3],
            ]);
        }
    }
    winit::window::Icon::from_rgba(rgba, canvas as u32, canvas as u32).ok()
}

struct Animation {
    graph: SceneGraph,
    /// game_object_id → node index, for O(1) lookup during draw upload (3.6).
    by_game_object: std::collections::HashMap<i64, usize>,
    /// transform_id → node index, for O(1) camera rebind per frame.
    by_transform: std::collections::HashMap<i64, usize>,
    // Parent indices precede children; built once at load time.
    order: Vec<(usize, Option<usize>)>,
    speeds: Vec<f64>,
    accumulator: f64,
    last: Option<Instant>,
}

impl Animation {
    fn new(scene: &Scene, graph: SceneGraph) -> Result<Self, String> {
        let mut speeds = vec![0.0; graph.nodes.len()];
        for doc in scene.documents().iter().filter(|doc| doc.class_id == 114) {
            let data = &doc.data["MonoBehaviour"];
            if data["m_Script"]["guid"].as_str() != Some(ROTATO_GUID)
                || data["m_Enabled"].as_i64() != Some(1)
            {
                continue;
            }
            let id = data["m_GameObject"]["fileID"]
                .as_i64()
                .ok_or("Rotato missing owner")?;
            let index = graph
                .nodes
                .iter()
                .position(|node| node.game_object_id == id)
                .ok_or("Rotato owner missing from graph")?;
            if !graph.nodes[index].active_in_hierarchy {
                continue;
            }
            let value = &data["speed"];
            let speed = value
                .as_f64()
                .or_else(|| value.as_i64().map(|n| n as f64))
                .ok_or("Rotato missing speed")?;
            if !speed.is_finite() {
                return Err("Rotato invalid speed".into());
            }
            speeds[index] += speed;
        }
        let mut order = Vec::with_capacity(graph.nodes.len());
        let mut done = vec![false; graph.nodes.len()];
        while order.len() < graph.nodes.len() {
            let before = order.len();
            for (i, node) in graph.nodes.iter().enumerate() {
                if done[i] {
                    continue;
                }
                let parent = match node.parent {
                    Some(id) => Some(
                        graph
                            .nodes
                            .iter()
                            .position(|n| n.transform_id == id)
                            .ok_or("missing animation parent")?,
                    ),
                    None => None,
                };
                if parent.is_none_or(|p| done[p]) {
                    order.push((i, parent));
                    done[i] = true;
                }
            }
            if before == order.len() {
                return Err("animation hierarchy cycle".into());
            }
        }
        let by_game_object = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.game_object_id, i))
            .collect();
        let by_transform = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.transform_id, i))
            .collect();
        Ok(Self {
            graph,
            by_game_object,
            by_transform,
            order,
            speeds,
            accumulator: 0.0,
            last: None,
        })
    }

    fn advance(&mut self, elapsed: f64) {
        // Unity TimeManager's Maximum Allowed Timestep is 0.04 seconds.
        self.accumulator += elapsed.min(0.04);
        let mut changed = false;
        while self.accumulator + 1e-12 >= FIXED_STEP {
            self.accumulator -= FIXED_STEP;
            for (node, speed) in self.graph.nodes.iter_mut().zip(&self.speeds) {
                if *speed == 0.0 {
                    continue;
                }
                let half = speed.to_radians() * 0.5;
                let (s, c) = half.sin_cos();
                let [x, y, z, w] = node.local_rotation;
                node.local_rotation = [x * c - z * s, y * c + w * s, z * c + x * s, w * c - y * s];
                node.local_matrix = ksp_assets::scene_graph::matrix(
                    node.local_position,
                    node.local_rotation,
                    node.local_scale,
                );
            }
            changed = true;
        }
        if changed {
            for &(i, parent) in &self.order {
                let local = self.graph.nodes[i].local_matrix;
                self.graph.nodes[i].world_matrix = parent.map_or(local, |p| {
                    ksp_assets::scene_graph::multiply(self.graph.nodes[p].world_matrix, local)
                });
            }
        }
    }
}

#[allow(dead_code)]
struct LoadedScene {
    loading: Option<loading::Loading>,
    menu: Option<menu::Menu>,
    animation: Option<Box<Animation>>,
    cutscene: Option<cutscene::Cutscene>,
    meshes: SceneMeshes,
    cameras: Vec<Camera>,
    draws: Vec<prepare::PreparedDraw>,
    canvas: canvas::Canvas,
    /// Interpreter state after binding the scene's MonoBehaviours and running
    /// the load-order messages (Awake/OnEnable). Present only for scenes whose
    /// assembly resolved; effects already applied are drained by the caller.
    #[allow(dead_code)] // consumed by the render layer in the next step
    scripts: Option<ScriptScene>,
    menu_buttons: Vec<MenuButton>,
    settings_cancel: Option<i64>,
    settings_apply: Option<i64>,
    settings_accept: Option<i64>,
    settings_revert: Option<i64>,
    reset_dialog: Option<settings_scene::ResetDialog>,
}

struct MenuButton {
    owner: i64,
    root: i64,
    world_matrix: [[f64; 4]; 4],
    center: [f64; 3],
    size: [f64; 3],
    name: String,
}

impl MenuButton {
    fn collect(scene: &Scene, graph: &SceneGraph) -> Vec<Self> {
        scene
            .documents()
            .iter()
            .filter(|doc| doc.class_id == 65)
            .filter_map(|doc| {
                let data = &doc.data["BoxCollider"];
                if data["m_Enabled"].as_i64() == Some(0) {
                    return None;
                }
                let owner = data["m_GameObject"]["fileID"].as_i64()?;
                let node = graph
                    .nodes
                    .iter()
                    .find(|node| node.game_object_id == owner)?;
                if !matches!(
                    node.name.as_str(),
                    "BaseMissions"
                        | "New Game"
                        | "Continue Game"
                        | "Addons"
                        | "Community"
                        | "Start Game"
                        | "Credits"
                        | "Settings"
                        | "Quit"
                        | "MissionBuilder"
                        | "PlayMissions"
                        | "Scenarios"
                        | "Back"
                        | "Merch"
                        | "Training"
                        | "BuyMakingHistory"
                        | "BuySerenity"
                ) {
                    return None;
                }
                let mut root = node.game_object_id;
                let mut parent = node.parent;
                while let Some(transform) = parent {
                    let Some(ancestor) = graph
                        .nodes
                        .iter()
                        .find(|ancestor| ancestor.transform_id == transform)
                    else {
                        break;
                    };
                    if ancestor.name.starts_with("stage ") {
                        root = ancestor.game_object_id;
                        break;
                    }
                    parent = ancestor.parent;
                }
                let vector = |key: &str| -> Option<[f64; 3]> {
                    let value = &data[key];
                    Some(std::array::from_fn(|i| {
                        value[["x", "y", "z"][i]]
                            .as_f64()
                            .or_else(|| value[["x", "y", "z"][i]].as_i64().map(|n| n as f64))
                            .unwrap_or(0.0)
                    }))
                };
                Some(Self {
                    owner,
                    root,
                    world_matrix: node.world_matrix,
                    center: vector("m_Center")?,
                    size: vector("m_Size")?,
                    name: node.name.clone(),
                })
            })
            .collect()
    }

    fn hit(
        &self,
        point: [f32; 2],
        extent: [f32; 2],
        camera: &Camera,
        world: [[f64; 4]; 4],
    ) -> Option<f64> {
        let [width, height] = extent;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let x = (2.0 * f64::from(point[0]) / f64::from(width) - 1.0)
            * (f64::from(width) / f64::from(height));
        let y = 1.0 - 2.0 * f64::from(point[1]) / f64::from(height);
        let direction = if camera.orthographic {
            [0.0, 0.0, 1.0]
        } else {
            let tan = (camera.field_of_view_degrees.to_radians() * 0.5).tan();
            normalize3([x * tan, y * tan, 1.0])
        };
        let origin = transform_point(
            camera.world_matrix,
            if camera.orthographic {
                [
                    x * camera.orthographic_size,
                    y * camera.orthographic_size,
                    0.0,
                ]
            } else {
                [0.0; 3]
            },
        );
        let direction = normalize3(transform_vector(camera.world_matrix, direction));
        let inverse = inverse_affine(world)?;
        let local_origin = transform_point(inverse, origin);
        let local_direction = transform_vector(inverse, direction);
        let mut near: f64 = 0.0;
        let mut far = f64::INFINITY;
        for axis in 0..3 {
            let half = self.size[axis] * 0.5;
            let min = self.center[axis] - half;
            let max = self.center[axis] + half;
            if local_direction[axis].abs() < 1e-12 {
                if local_origin[axis] < min || local_origin[axis] > max {
                    return None;
                }
                continue;
            }
            let mut a = (min - local_origin[axis]) / local_direction[axis];
            let mut b = (max - local_origin[axis]) / local_direction[axis];
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            near = near.max(a);
            far = far.min(b);
            if near > far {
                return None;
            }
        }
        (far >= 0.0).then_some(near.max(0.0))
    }
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let length = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    v.map(|x| x / length)
}

fn transform_point(m: [[f64; 4]; 4], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2] + m[i][3])
}

fn transform_vector(m: [[f64; 4]; 4], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

fn inverse_affine(m: [[f64; 4]; 4]) -> Option<[[f64; 4]; 4]> {
    let [a, b, c] = [m[0][0], m[0][1], m[0][2]];
    let [d, e, f] = [m[1][0], m[1][1], m[1][2]];
    let [g, h, i] = [m[2][0], m[2][1], m[2][2]];
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !det.is_finite() || det.abs() < 1e-15 {
        return None;
    }
    let mut out = [[0.0; 4]; 4];
    out[0] = [
        (e * i - f * h) / det,
        (c * h - b * i) / det,
        (b * f - c * e) / det,
        0.0,
    ];
    out[1] = [
        (f * g - d * i) / det,
        (a * i - c * g) / det,
        (c * d - a * f) / det,
        0.0,
    ];
    out[2] = [
        (d * h - e * g) / det,
        (b * g - a * h) / det,
        (a * e - b * d) / det,
        0.0,
    ];
    for row in out.iter_mut().take(3) {
        row[3] = -(row[0] * m[0][3] + row[1] * m[1][3] + row[2] * m[2][3]);
    }
    out[3][3] = 1.0;
    Some(out)
}

/// Outcome of running the scene's scripts: the drained host effects plus the
/// bind diagnostics. The VM itself is not `Send` (Rc-based heap), so it lives
/// and dies inside `LoadedScene::load`; only its observable effects cross the
/// thread boundary.
#[allow(dead_code)] // consumed by the render layer in the next step
struct ScriptScene {
    effects: crate::unity_host::HostEffects,
    behaviours_bound: usize,
    notes: Vec<String>,
}

enum LoadEvent {
    Saves(u64, Result<ksp_assets::saves::Catalog, String>),
    Progress(String),
    GuidIndex(Arc<GuidIndex>),
    Fraction(String, f32),
    Ready(Phase, Box<LoadedScene>),
    NavigationFailed(Phase, String),
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Loading,
    MainMenu,
    Settings,
    Credits,
    SpaceCenter,
    Editor,
    TrackingStation,
    Flight,
}

impl Phase {
    fn file(self) -> &'static str {
        match self {
            Self::Loading => "ksploading.unity",
            Self::MainMenu => "kspMainMenu.unity",
            Self::Settings => "kspsettings.unity",
            Self::Credits => "kspcredits.unity",
            Self::SpaceCenter => "spaceCenter.unity",
            Self::Editor => "editor.unity",
            Self::TrackingStation => "trackingStation.unity",
            Self::Flight => "pFlight4.unity",
        }
    }

    fn from_file(name: &str) -> Result<Self, String> {
        [
            Self::MainMenu,
            Self::Settings,
            Self::Credits,
            Self::SpaceCenter,
            Self::Editor,
            Self::TrackingStation,
            Self::Flight,
        ]
        .into_iter()
        .find(|phase| phase.file() == name)
        .ok_or_else(|| format!("Unsupported KSP_START_SCENE: {name}"))
    }

    fn label(self) -> &'static str {
        match self {
            Self::Loading => "Loading",
            Self::MainMenu => "Main Menu",
            Self::Settings => "Settings",
            Self::Credits => "Credits",
            Self::SpaceCenter => "Space Center",
            Self::Editor => "Editor",
            Self::TrackingStation => "Tracking Station",
            Self::Flight => "Flight",
        }
    }
}

fn stage<T, E>(
    mut report: impl FnMut(String),
    label: &str,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    report(format!("{label}: started"));
    let started = Instant::now();
    let result = work();
    let status = if result.is_ok() {
        "completed"
    } else {
        "failed"
    };
    report(format!("{label}: {status} in {:.2?}", started.elapsed()));
    result
}

fn load_stage<T, E>(
    proxy: &EventLoopProxy<LoadEvent>,
    label: &str,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    stage(
        |message| {
            let _ = proxy.send_event(LoadEvent::Progress(message));
        },
        label,
        work,
    )
}

fn select_menu_environment(scene: &Scene, graph: &mut SceneGraph) -> Vec<String> {
    let mut diagnostics = Vec::new();
    for doc in scene.documents().iter().filter(|doc| doc.class_id == 114) {
        let data = &doc.data["MonoBehaviour"];
        if data["m_Script"]["guid"].as_str() != Some(MAIN_MENU_ENV_GUID)
            || data["m_Enabled"].as_i64() != Some(1)
        {
            continue;
        }
        let owner = data["m_GameObject"]["fileID"].as_i64();
        if !graph
            .nodes
            .iter()
            .any(|node| Some(node.game_object_id) == owner && node.active_in_hierarchy)
        {
            diagnostics.push(format!(
                "MainMenuEnvLogic {}: owner missing or inactive; skipped",
                doc.file_id
            ));
            continue;
        }
        let random = &data["randomAreaAtStartup"];
        let random_enabled = random.as_bool() == Some(true) || random.as_i64() == Some(1);
        let starting = &data["startingArea"];
        let reference = match starting["fileID"].as_i64() {
            Some(id) if id != 0 => Some(starting),
            Some(0) => data["areas"].as_vec().and_then(|areas| areas.get(1)),
            _ => None,
        };
        let selected = reference
            .filter(|reference| reference["guid"].is_badvalue())
            .and_then(|reference| reference["fileID"].as_i64())
            .filter(|id| *id != 0 && !random_enabled);
        if let Some(id) = selected {
            if let Err(error) = graph.set_active(id, true) {
                diagnostics.push(format!(
                    "MainMenuEnvLogic {}: area {id}: {error}",
                    doc.file_id
                ));
            }
        } else if starting.is_badvalue() && data["areas"].is_badvalue() {
            let root = |owner: i64| {
                let mut node = graph.nodes.iter().find(|n| n.game_object_id == owner)?;
                while let Some(parent) = node.parent {
                    let Some(next) = graph.nodes.iter().find(|n| n.transform_id == parent) else {
                        break;
                    };
                    node = next;
                }
                (!node.active_self).then_some(node.game_object_id)
            };
            let mut candidates = std::collections::BTreeMap::<i64, (usize, usize)>::new();
            for component in scene.documents().iter().filter(|d| d.class_id == 114) {
                let script = &component.data["MonoBehaviour"];
                let is_bobber = match script["m_Script"]["guid"].as_str() {
                    Some(ROTATO_GUID) => false,
                    Some("c4f514d518eb1ca57c8a3fbec6287f87") => true,
                    _ => continue,
                };
                let owner = script["m_GameObject"]["fileID"].as_i64();
                if script["m_Enabled"].as_i64() == Some(1)
                    && let Some(id) = owner.and_then(root)
                {
                    let score = candidates.entry(id).or_default();
                    if is_bobber {
                        score.1 += 1;
                    } else {
                        score.0 += 1;
                    }
                }
            }
            let mut matching = candidates
                .into_iter()
                .filter(|(_, (rotators, bobbers))| *rotators > 0 && *bobbers > 0);
            if let Some((id, _)) = matching.next().filter(|_| matching.next().is_none()) {
                if let Err(error) = graph.set_active(id, true) {
                    diagnostics.push(error);
                }
            } else {
                diagnostics.push("MainMenuEnvLogic: startingArea missing and no unique branch with Rotato and Bobber".into());
            }
        } else {
            diagnostics.push(format!(
                "MainMenuEnvLogic {}: startingArea or areas[1] is invalid; environment unchanged",
                doc.file_id
            ));
        }
        diagnostics.push(format!(
            "MainMenuEnvLogic {}: camera movement and UI fading are unsupported",
            doc.file_id
        ));
        if data["camPivots"].is_badvalue() || data["landscapeCamera"].is_badvalue() {
            diagnostics.push(format!(
                "MainMenuEnvLogic {}: camPivots or landscapeCamera not serialized; camera activation retained",
                doc.file_id
            ));
        }
        if random_enabled {
            diagnostics.push(format!("MainMenuEnvLogic {}: menu-visited state and random startup selection are unsupported", doc.file_id));
        }
    }
    diagnostics
}

fn integrate_credits(
    loaded: credits::CreditsScene,
    graph: &SceneGraph,
    meshes: &mut SceneMeshes,
    draws: &mut Vec<prepare::PreparedDraw>,
) -> Result<Vec<String>, String> {
    let texture_offset = meshes.textures.len();
    let credits_draw_count = loaded.draws.len();
    let mut diagnostics = loaded.diagnostics;
    for (ordinal, draw) in loaded.draws.into_iter().enumerate() {
        let node = graph
            .nodes
            .iter()
            .find(|node| node.game_object_id == draw.game_object_id)
            .ok_or_else(|| {
                format!(
                    "Credits TextMesh {}: GameObject {} is absent from the original scene graph",
                    draw.component_id, draw.game_object_id
                )
            })?;
        let mut texture = draw.texture;
        for pixel in texture.rgba.chunks_exact_mut(4) {
            pixel[0] = (f32::from(pixel[0]) * draw.color[0].clamp(0.0, 1.0)) as u8;
            pixel[1] = (f32::from(pixel[1]) * draw.color[1].clamp(0.0, 1.0)) as u8;
            pixel[2] = (f32::from(pixel[2]) * draw.color[2].clamp(0.0, 1.0)) as u8;
            pixel[3] = (f32::from(pixel[3]) * draw.color[3].clamp(0.0, 1.0)) as u8;
        }
        meshes.textures.push(texture);
        draws.push(prepare::PreparedDraw {
            game_object_id: draw.game_object_id,
            mesh_index: usize::MAX - ordinal,
            submesh_index: 0,
            vertices: Arc::new(draw.vertices),
            indices: Arc::new(draw.indices),
            texture_index: texture_offset + ordinal,
            world_matrix: draw.world_matrix,
            layer: node.layer,
            transparent: draw.transparent,
        });
    }
    diagnostics.push(format!(
        "{credits_draw_count} original TextMesh draws mapped to scene nodes"
    ));
    Ok(diagnostics)
}

impl LoadedScene {
    fn load(
        phase: Phase,
        index: &GuidIndex,
        proxy: &EventLoopProxy<LoadEvent>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let name = phase.file();
        let root = ksp_assets::install_root()
            .ok_or_else(|| format!("{name}: KSP install root not found"))?;
        let path = root.join("Assets/_Scenes").join(name);
        let mut scene = load_stage(proxy, &format!("{name} scene"), || {
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            ksp_assets::unity::Scene::from_documents(ksp_assets::unity::parse_as(&text, name)?)
        })
        .map_err(|error| format!("{name}: {error}"))?;
        if phase == Phase::Settings {
            scene = settings_scene::expand_settings_scene(&scene, index)?;
        } else if phase == Phase::Flight {
            scene = ksp_assets::prefab::with_canvas_spawners(&scene, index)?;
        }
        let _ = proxy.send_event(LoadEvent::Progress(format!(
            "{name}: loaded {} documents",
            scene.documents().len()
        )));
        let recovered = if name == "kspMainMenu.unity" {
            ksp_assets::recovered_menu_data()
                .map(|path| tmp::read(&path).map(|root| (path, root)))
                .transpose()
                .map_err(|error| format!("MainMenu recovery: {error}"))?
        } else {
            None
        };
        let mut menu = None;
        let mut reset_dialog = None;
        let assets = load_stage(proxy, &format!("{name} scene collection"), || {
            match phase {
                Phase::Editor => return editor_scene::collect_editor_assets(&scene, index),
                Phase::TrackingStation => {
                    return tracking_station::collect_tracking_station_assets(&scene, index);
                }
                _ => {}
            }
            SceneAssets::try_collect(&scene, index, |scene, graph| {
                if name == "kspsettings.unity"
                    && let Some(screen) = scene.documents().iter().find(|doc| {
                        doc.class_id == 1
                            && doc.data["GameObject"]["m_Name"].as_str() == Some("Screen")
                    })
                {
                    graph.set_active(screen.file_id, true)?;
                    reset_dialog = settings_scene::prepare_dialog(scene, index, graph);
                }
                if let Some((_, root)) = &recovered {
                    menu = Some(menu::Menu::read(root, scene, graph)?);
                } else if phase == Phase::MainMenu {
                    for diagnostic in select_menu_environment(scene, graph) {
                        let _ = proxy.send_event(LoadEvent::Progress(diagnostic));
                    }
                }
                Ok(())
            })
        })?;
        let mut canvas = canvas::Canvas::collect(&assets, index);
        let loading = if name == "ksploading.unity" {
            let path = ksp_assets::recovered_loading_data()
                .ok_or("Loading recovery data missing; set KSP_LOADING_DATA")?;
            Some(
                loading::Loading::collect(&path, &assets, &mut canvas)
                    .map_err(|error| format!("Loading recovery: {error}"))?,
            )
        } else {
            None
        };
        for diagnostic in &canvas.diagnostics {
            let _ = proxy.send_event(LoadEvent::Progress(diagnostic.clone()));
        }
        let mut draws = load_stage(proxy, &format!("{name} draw preparation"), || {
            if phase == Phase::SpaceCenter {
                space_center_scene::prepare_space_center_scene(&assets)
                    .map(|prepared| prepared.draws)
            } else {
                Ok(prepare::prepare(&assets.meshes))
            }
        })?;
        let SceneAssets {
            documents: scene,
            graph,
            cameras,
            mut meshes,
            ..
        } = assets;
        for camera in &cameras {
            if camera.enabled && camera.active_in_hierarchy && camera.clear_flags == 1 {
                let _ = proxy.send_event(LoadEvent::Progress(format!(
                    "Camera {}: skybox is unsupported; falling back to background color",
                    camera.component_id
                )));
            }
        }
        let _ = proxy.send_event(LoadEvent::Progress(format!(
            "Scene: {} meshes, {} instances, {} materials, {} textures, {} failures",
            meshes.meshes.len(),
            meshes.instances.len(),
            meshes.materials.len(),
            meshes.textures.len(),
            meshes.failures.len()
        )));
        for failure in &meshes.failures {
            let _ = proxy.send_event(LoadEvent::Progress(format!(
                "Scene object {}: {}",
                failure.game_object_id, failure.message
            )));
        }
        let mut cutscene = None;
        if phase == Phase::Credits {
            cutscene = cutscene::Cutscene::load(&scene, &graph, &cameras)?;
            let loaded = credits::load(&scene, &graph, index)?;
            let credits_draw_count = loaded.draws.len();
            for diagnostic in integrate_credits(loaded, &graph, &mut meshes, &mut draws)? {
                let _ = proxy.send_event(LoadEvent::Progress(format!("Credits: {diagnostic}")));
            }
            let _ = proxy.send_event(LoadEvent::Progress(format!(
                "Credits: integrated {credits_draw_count} original TextMesh draws"
            )));
        }
        if name == "kspMainMenu.unity" {
            if let Some((path, root)) = &recovered {
                let recovered = tmp::load(path, root, &scene, &graph, tmp::SdfOptions::default())
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                for diagnostic in recovered.diagnostics {
                    let _ = proxy.send_event(LoadEvent::Progress(diagnostic));
                }
                let texture_offset = meshes.textures.len();
                meshes.textures.extend(recovered.textures);
                draws.extend(recovered.draws.into_iter().map(|mut draw| {
                    draw.texture_index += texture_offset;
                    draw
                }));
            } else {
                let _ = proxy.send_event(LoadEvent::Progress(
                    "Main menu TMP unavailable: recovered menu data was not found".into(),
                ));
            }
        }
        // SettingsScreen.Start depends on Unity prefab instantiation and a
        // coroutine, neither of which the host implements. Running every KSP
        // behaviour here only adds seconds before the scene is presented.
        let scripts = if name == "kspsettings.unity" {
            let _ = proxy.send_event(LoadEvent::Progress(
                "kspsettings.unity scripts: deferred; Unity prefab lifecycle is unavailable".into(),
            ));
            None
        } else {
            match load_stage(proxy, &format!("{name} script binding"), || {
                bind_scene_scripts(&scene, &graph, index, proxy)
            }) {
                Ok(s) => Some(s),
                Err(e) => {
                    let _ = proxy.send_event(LoadEvent::Progress(format!("{name} scripts: {e}")));
                    None
                }
            }
        };
        // Merge script-set TMP/text into the canvas so actual text overlays
        // appear on top of the render. Match by component file_id — the
        // MonoBehaviour document id maps to our element id.
        if let Some(ref scripts) = scripts {
            for &(target, ref text) in &scripts.effects.text_sets {
                if let Some(element) = canvas.elements.iter_mut().find(|e| e.id == target) {
                    // Keep the existing font/size if it was already text.
                    let (size, font) = match &element.graphic {
                        canvas::Graphic::Text(_, s, f) => (*s, *f),
                        _ => (14.0, 0),
                    };
                    element.graphic = canvas::Graphic::Text(text.clone(), size, font);
                }
            }
        }
        if phase == Phase::Editor {
            editor_scene::check_editor_renderability(&cameras, &draws, &canvas)?;
        }
        let visible_mesh = draws.iter().any(|draw| {
            cameras.iter().any(|c| {
                c.enabled && c.active_in_hierarchy && c.culling_mask & (1_u32 << draw.layer) != 0
            })
        });
        if !visible_mesh
            && !canvas.elements.iter().any(|e| match &e.graphic {
                canvas::Graphic::Image(i) => canvas.textures.get(*i).is_some(),
                canvas::Graphic::LoadingScreen => loading.is_some(),
                canvas::Graphic::Text(text, _, i) => {
                    !text.trim().is_empty() && canvas.fonts.get(*i).is_some()
                }
                canvas::Graphic::Button { label, .. } => {
                    !label.trim().is_empty() && !canvas.fonts.is_empty()
                }
            })
        {
            return Err(format!(
                "{name}: no visible scene geometry or UI content ({} cameras, {} elements)",
                cameras.len(),
                canvas.elements.len()
            )
            .into());
        }
        let settings_cancel = if phase == Phase::Settings {
            settings_scene::cancel_button(&scene, index)
        } else {
            None
        };
        let settings_apply = if phase == Phase::Settings {
            settings_scene::apply_button(&scene, index)
        } else {
            None
        };
        let settings_accept = if phase == Phase::Settings {
            settings_scene::accept_button(&scene, index)
        } else {
            None
        };
        let menu_buttons = MenuButton::collect(&scene, &graph);
        let animation = if scene.documents().iter().any(|doc| {
            doc.class_id == 114
                && doc.data["MonoBehaviour"]["m_Script"]["guid"].as_str() == Some(ROTATO_GUID)
        }) {
            Some(Box::new(Animation::new(&scene, graph)?))
        } else {
            None
        };
        if !menu_buttons.is_empty() {
            let _ = proxy.send_event(LoadEvent::Progress(format!(
                "Main menu: {} 3D collider buttons ready",
                menu_buttons.len()
            )));
        }
        if let Some(menu) = &menu {
            let _ = proxy.send_event(LoadEvent::Progress(menu.description()));
        }
        Ok(Self {
            loading,
            menu,
            animation,
            cutscene,
            meshes,
            cameras,
            draws,
            canvas,
            scripts,
            menu_buttons,
            settings_cancel,
            settings_apply,
            settings_accept,
            settings_revert: if phase == Phase::Settings {
                settings_scene::revert_button(&scene, index)
            } else {
                None
            },
            reset_dialog,
        })
    }
}

/// Bind one scene's MonoBehaviours to the real `Assembly-CSharp.dll` and run
/// the Unity load-order messages. Assembly path comes from the KSP install
/// (Steam layout); the app root drives `KSPUtil.ApplicationRootPath`.
fn bind_scene_scripts(
    scene: &ksp_assets::unity::Scene,
    graph: &ksp_assets::scene_graph::SceneGraph,
    index: &GuidIndex,
    proxy: &EventLoopProxy<LoadEvent>,
) -> Result<ScriptScene, String> {
    let managed = crate::ksp_install::managed_assembly()?;
    let app_root = crate::ksp_install::app_root()?;
    let mut rt = runtime::ScriptRuntime::load(&managed, app_root)?;
    let report = scene_bind::bind_scene(&mut rt, scene, graph, index)?;
    let _ = proxy.send_event(LoadEvent::Progress(format!(
        "scripts: {} behaviours bound, {} notes",
        report.behaviours.len(),
        report.notes.len()
    )));
    for note in &report.notes {
        let _ = proxy.send_event(LoadEvent::Progress(format!("bind: {note}")));
    }
    // Initial Unity load eligibility: Awake runs on active hierarchy objects
    // even when the Behaviour itself is disabled. OnEnable and Start require
    // both active hierarchy and an enabled Behaviour. This is only the initial
    // scene pass; runtime enable/disable scheduling remains unsolved.
    if let Err(e) = rt.dispatch_message(&report.awake_behaviours, "Awake") {
        let _ = proxy.send_event(LoadEvent::Progress(format!("scripts Awake: {e}")));
    }
    if let Err(e) = rt.dispatch_message(&report.enabled_behaviours, "OnEnable") {
        let _ = proxy.send_event(LoadEvent::Progress(format!("scripts OnEnable: {e}")));
    }
    // Start runs after all initial Awake/OnEnable calls. This is where
    // TextProButton3D picks its text, MainMenuEnvLogic selects the zone, and
    // UIMasterController re-binds UI to the canvas.
    if let Err(e) = rt.dispatch_message(&report.enabled_behaviours, "Start") {
        let _ = proxy.send_event(LoadEvent::Progress(format!("scripts Start: {e}")));
    }
    let effects = rt.take_effects();
    let _ = proxy.send_event(LoadEvent::Progress(format!(
        "scripts: Awake produced {} log lines, {} text sets, {} progress sets",
        effects.logs.len(),
        effects.text_sets.len(),
        effects.progress_sets.len()
    )));
    for line in &effects.logs {
        let _ = proxy.send_event(LoadEvent::Progress(format!("cil: {line}")));
    }
    Ok(ScriptScene {
        effects,
        behaviours_bound: report.behaviours.len(),
        notes: report.notes,
    })
}

struct RenderObject {
    node_index: Option<usize>,
    owner: i64,
    handle: SceneHandle,
    world_matrix: [[f64; 4]; 4],
    layer: u8,
    transparent: bool,
}

#[derive(Default)]
struct App {
    failure: Option<String>,
    objects: Vec<RenderObject>,
    opaque: Vec<Vec<Draw>>,
    transparent: Vec<Vec<Draw>>,
    order: Vec<usize>,
    renderer: Option<WindowDevice>,
    window: Option<Arc<Window>>,
    scene: Option<LoadedScene>,
    loading_fraction: f32,
    loading_title: String,
    phase: Phase,
    scene_presented: bool,
    pending: std::collections::VecDeque<(Phase, LoadedScene)>,
    upload: Option<(Phase, LoadedScene, usize)>,
    next_objects: Vec<RenderObject>,
    /// GPU-upload cache (3.7): maps (mesh, submesh, texture) → SceneHandle so
    /// repeated instances of the same mesh bind one GPU buffer. Cleared with
    /// the scene.
    scene_handle_cache: std::collections::HashMap<(usize, usize, usize), SceneHandle>,
    active_handles: Vec<SceneHandle>,
    staged_handles: Vec<SceneHandle>,
    ui_textures: UiTextures,
    images: Vec<OverlayImage>,
    hits: Vec<(OverlayRect, usize)>,
    settings_focus: Option<usize>,
    reset_open: bool,
    reset_presented: bool,
    draft_fullscreen: bool,
    shift_down: bool,
    pointer: Option<[f32; 2]>,
    pressed: Option<usize>,
    menu_pressed: Option<usize>,
    trace_menu_hits: bool,
    navigation_pending: bool,
    proxy: Option<EventLoopProxy<LoadEvent>>,
    loading_continue: Option<std::sync::mpsc::SyncSender<()>>,
    status_message: Option<String>,
    save_browser: Option<save_browser::Browser>,
    save_request: u64,
}

impl App {
    fn move_settings_focus(&mut self, backwards: bool) {
        let n = self.hits.len();
        if n == 0 {
            // A resize or popup transition clears hit boxes until the next frame.
            // Keep the intended focus, especially Cancel in the reset dialog.
            return;
        }
        // Keep draw order intact for pointer hit testing.
        let mut order = self.hits.clone();
        order.sort_by(|(a, _), (b, _)| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        let current = order
            .iter()
            .position(|(_, i)| Some(*i) == self.settings_focus);
        let next = match (current, backwards) {
            (Some(i), true) => (i + n - 1) % n,
            (Some(i), false) => (i + 1) % n,
            (None, true) => n - 1,
            (None, false) => 0,
        };
        self.settings_focus = Some(order[next].1);
    }

    fn show_reset(&mut self, open: bool) {
        let Some(scene) = &self.scene else { return };
        let Some(dialog) = &scene.reset_dialog else {
            return;
        };
        let target = if open { dialog.dismiss } else { dialog.open };
        self.settings_focus = scene.canvas.elements.iter().position(|e| e.id == target);
        self.reset_open = open;
        self.hits.clear();
        self.pressed = None;
        self.status_message = None;
    }

    fn apply_display(&mut self, fullscreen: bool, leave: bool) {
        if let Err(e) =
            settings_scene::save_fullscreen(&settings_scene::settings_data_path(), fullscreen)
        {
            self.status_message = Some(format!("Save failed: {e}"));
            return;
        }
        self.draft_fullscreen = fullscreen;
        if let Some(window) = &self.window
            && window.fullscreen().is_some() != fullscreen
        {
            window
                .set_fullscreen(fullscreen.then_some(winit::window::Fullscreen::Borderless(None)));
        }
        if leave {
            self.return_to_menu();
        } else {
            self.status_message = Some("Display settings saved.".into());
        }
    }

    fn activate_canvas_button(&mut self, index: usize) {
        let Some(scene) = &self.scene else { return };
        let Some(element) = scene.canvas.elements.get(index) else {
            return;
        };
        let canvas::Graphic::Button { target, method, .. } = &element.graphic else {
            return;
        };
        if let Some(dialog) = &scene.reset_dialog {
            if self.reset_open {
                if element.id == dialog.dismiss {
                    self.show_reset(false);
                } else if element.id == dialog.confirm {
                    self.apply_display(false, true);
                }
                return;
            }
            if element.id == dialog.open {
                self.show_reset(true);
                return;
            }
        }
        let accept = scene.settings_accept == Some(element.id);
        if scene.settings_cancel == Some(element.id) {
            self.return_to_menu();
        } else if accept || scene.settings_apply == Some(element.id) {
            self.apply_display(self.draft_fullscreen, accept);
        } else if scene.settings_revert == Some(element.id) {
            self.draft_fullscreen = self
                .window
                .as_ref()
                .is_some_and(|w| w.fullscreen().is_some());
            self.status_message = Some("Pending changes discarded.".into());
        } else {
            self.status_message = Some(
                if self.phase == Phase::Settings {
                    "Settings editing is unavailable. No changes were made."
                } else {
                    "This control is unavailable in this client build."
                }
                .into(),
            );
            eprintln!(
                "Canvas Button {} clicked: unsupported callback (target={target:?}, method={method:?})",
                element.id
            );
        }
    }

    fn hit(&self) -> Option<usize> {
        let point = self.pointer?;
        self.hits
            .iter()
            .rev()
            .find(|(rect, _)| canvas::contains(*rect, point))
            .map(|(_, index)| *index)
    }

    fn menu_hit(&self) -> Option<usize> {
        let scene = self.scene.as_ref()?;
        if self.phase != Phase::MainMenu || self.save_browser.is_some() {
            return None;
        }
        let point = self.pointer?;
        let window = self.window.as_ref()?;
        let extent = window.inner_size();
        let extent = [extent.width as f32, extent.height as f32];
        let camera = scene
            .cameras
            .iter()
            .find(|camera| {
                scene
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.camera_id() == camera.component_id)
                    && camera.enabled
                    && camera.active_in_hierarchy
            })
            .or_else(|| {
                scene
                    .cameras
                    .iter()
                    .filter(|camera| camera.enabled && camera.active_in_hierarchy)
                    .max_by(|a, b| a.depth.total_cmp(&b.depth))
            })?;
        scene
            .menu_buttons
            .iter()
            .enumerate()
            .filter_map(|(index, button)| {
                let active = scene.animation.as_ref().is_none_or(|animation| {
                    animation
                        .graph
                        .nodes
                        .iter()
                        .find(|node| node.game_object_id == button.owner)
                        .is_some_and(|node| node.active_in_hierarchy)
                });
                if !active {
                    return None;
                }
                let world = scene
                    .animation
                    .as_ref()
                    .and_then(|animation| {
                        animation
                            .by_game_object
                            .get(&button.owner)
                            .map(|&i| animation.graph.nodes[i].world_matrix)
                    })
                    .unwrap_or(button.world_matrix);
                button
                    .hit(point, extent, camera, world)
                    .map(|distance| (distance, index))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, index)| index)
    }
}

fn build_ui(
    scene: &LoadedScene,
    reset_open: bool,
    size: [f32; 2],
    textures: &UiTextures,
    images: &mut Vec<OverlayImage>,
    hits: &mut Vec<(OverlayRect, usize)>,
) {
    use canvas::Graphic;
    let [w, h] = size;
    images.clear();
    hits.clear();
    if w <= 0. || h <= 0. {
        return;
    }
    for (index, element) in scene.canvas.elements.iter().enumerate() {
        let popup = scene
            .reset_dialog
            .as_ref()
            .is_some_and(|d| d.elements.contains(&element.id));
        if popup && !reset_open {
            continue;
        }
        let bounds = scene
            .loading
            .as_ref()
            .map_or_else(|| element.rect(w, h), |loading| loading.rect(element, w, h));
        match &element.graphic {
            Graphic::Image(i) => {
                if let Some(&texture) = textures.canvas.get(*i) {
                    if let Some(slice) = scene.canvas.slices.get(&element.id) {
                        slice.append(images, texture, bounds, textures.canvas_dimensions[*i]);
                    } else {
                        images.push(OverlayImage {
                            texture,
                            rect: bounds,
                            uv: [0., 0., 1., 1.],
                        });
                    }
                }
            }
            Graphic::LoadingScreen => {
                if let Some(loading) = &scene.loading {
                    let (texture_index, screen_alpha, _) = loading.screen();
                    if let Some(&texture) = textures.canvas.get(texture_index) {
                        let [image_width, image_height] = textures.canvas_dimensions[texture_index];
                        let image_aspect = image_width as f32 / image_height as f32;
                        let viewport_aspect = w / h;
                        let uv = if image_aspect > viewport_aspect {
                            let visible = viewport_aspect / image_aspect;
                            [(1.0 - visible) * 0.5, 0.0, (1.0 + visible) * 0.5, 1.0]
                        } else {
                            let visible = image_aspect / viewport_aspect;
                            [0.0, (1.0 - visible) * 0.5, 1.0, (1.0 + visible) * 0.5]
                        };
                        let mut rect = bounds;
                        rect.color[3] *= screen_alpha;
                        images.push(OverlayImage { texture, rect, uv });
                    }
                }
            }
            Graphic::Text(text, size, i) => {
                let loading_text = scene
                    .loading
                    .as_ref()
                    .and_then(|loading| loading.text(element.id));
                let text = loading_text.as_deref().unwrap_or(text);
                if let (Some(font), Some(&texture)) =
                    (scene.canvas.fonts.get(*i), textures.fonts.get(*i))
                {
                    let height = bounds.height.min(*size);
                    let y = if scene.canvas.middle_aligned.contains(&element.id) {
                        bounds.y + (bounds.height - height) * 0.5
                    } else {
                        bounds.y
                    };
                    font.text(
                        images,
                        texture,
                        OverlayRect {
                            y,
                            height,
                            ..bounds
                        },
                        text,
                    );
                }
            }
            Graphic::Button { label, .. } => {
                if popup == reset_open {
                    hits.push((bounds, index));
                }
                if bounds.width > 0.0
                    && bounds.height > 0.0
                    && !label.is_empty()
                    && let Some(font) = scene.canvas.fonts.first()
                    && let Some(&texture) = textures.fonts.first()
                {
                    font.text(images, texture, bounds, label);
                }
            }
        }
    }
    // One-shot diagnostic: how many images did we actually push?
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if !scene.canvas.elements.is_empty() {
            eprintln!(
                "build_ui: {} elements -> {} images, {} hits",
                scene.canvas.elements.len(),
                images.len(),
                hits.len()
            );
            // Debug layout: print parent_chain of first 3 elements.
            for (i, el) in scene.canvas.elements.iter().take(3).enumerate() {
                eprintln!(
                    "  element {i} (id {}): {} parents",
                    el.id,
                    el.parent_chain.len()
                );
                for (j, layout) in el.parent_chain.iter().enumerate() {
                    eprintln!(
                        "    [{j}] anchor=({},{})→({},{}) pos=({},{}) size=({},{}) pivot=({},{})",
                        layout.anchor_min[0],
                        layout.anchor_min[1],
                        layout.anchor_max[0],
                        layout.anchor_max[1],
                        layout.anchored_position[0],
                        layout.anchored_position[1],
                        layout.size_delta[0],
                        layout.size_delta[1],
                        layout.pivot[0],
                        layout.pivot[1]
                    );
                }
            }
        }
    });
}

#[derive(Default)]
struct UiTextures {
    canvas: Vec<SceneHandle>,
    canvas_dimensions: Vec<[u32; 2]>,
    fonts: Vec<SceneHandle>,
    atlas_revisions: Vec<usize>,
}

impl UiTextures {
    fn sync_fonts(
        &mut self,
        renderer: &mut WindowDevice,
        fonts: &[canvas::Glyphs],
    ) -> Result<(), ksp_render::window::WindowError> {
        for ((font, &handle), revision) in
            fonts.iter().zip(&self.fonts).zip(&mut self.atlas_revisions)
        {
            if *revision != font.atlas_revision() {
                let pixels = font.pixels.borrow();
                renderer.update_texture(handle, pixels.width, pixels.height, &pixels.rgba)?;
                *revision = font.atlas_revision();
            }
        }
        Ok(())
    }

    fn upload(
        renderer: &mut WindowDevice,
        scene: &LoadedScene,
        staged: &mut Vec<SceneHandle>,
    ) -> Result<Self, ksp_render::window::WindowError> {
        let mut upload = |texture: &ksp_assets::texture::Texture| {
            canvas::upload(renderer, texture).inspect(|handle| staged.push(*handle))
        };
        Ok(Self {
            atlas_revisions: scene
                .canvas
                .fonts
                .iter()
                .map(canvas::Glyphs::atlas_revision)
                .collect(),
            fonts: scene
                .canvas
                .fonts
                .iter()
                .map(|font| upload(&font.pixels.borrow()))
                .collect::<Result<_, _>>()?,
            canvas_dimensions: scene
                .canvas
                .textures
                .iter()
                .map(|texture| [texture.width, texture.height])
                .collect(),
            canvas: scene
                .canvas
                .textures
                .iter()
                .map(upload)
                .collect::<Result<_, _>>()?,
        })
    }
}

fn return_scene_destination(phase: &Phase) -> Option<(&'static str, Phase)> {
    can_return_to_menu(phase).then_some((Phase::MainMenu.file(), Phase::MainMenu))
}

fn can_return_to_menu(phase: &Phase) -> bool {
    !matches!(phase, Phase::Loading | Phase::MainMenu)
}

fn menu_scene_destination(name: &str) -> Option<(&'static str, Phase)> {
    let phase = match name {
        "Settings" => Phase::Settings,
        "Credits" => Phase::Credits,
        "New Game" => Phase::SpaceCenter,
        _ => return None,
    };
    Some((phase.file(), phase))
}

impl App {
    fn return_to_menu(&mut self) {
        if let Some((_, phase)) = return_scene_destination(&self.phase) {
            self.request_scene(phase);
        }
    }

    fn request_scene(&mut self, phase: Phase) {
        if self.navigation_pending || !self.scene_presented || self.phase == phase {
            return;
        }
        let Some(proxy) = self.proxy.clone() else {
            return;
        };
        self.pressed = None;
        self.menu_pressed = None;
        self.navigation_pending = true;
        self.status_message = Some(format!("Loading {}...", phase.label()));
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let index = GUID_INDEX.get().ok_or("GUID index is not ready")?;
                LoadedScene::load(phase, index, &proxy).map_err(|e| e.to_string())
            }))
            .unwrap_or_else(|_| Err("scene loader panicked".to_owned()));
            let event = match result {
                Ok(scene) => LoadEvent::Ready(phase, Box::new(scene)),
                Err(error) => LoadEvent::NavigationFailed(phase, error),
            };
            let _ = proxy.send_event(event);
        });
    }

    fn navigation_failed(&mut self, phase: Phase, error: String) {
        eprintln!("{} unavailable: {error}", phase.label());
        self.navigation_pending = false;
        self.status_message = Some(format!(
            "{} unavailable. Press Esc to dismiss.",
            phase.label()
        ));
    }

    fn upload_failed(&mut self, event_loop: &ActiveEventLoop, phase: Phase, message: String) {
        self.upload = None;
        self.next_objects.clear();
        self.scene_handle_cache.clear();
        if let Some(renderer) = &mut self.renderer
            && let Err(error) = renderer.unload_scenes(&self.staged_handles)
        {
            self.fail(
                event_loop,
                format!("{message}; failed to release staged resources: {error}"),
            );
            return;
        }
        self.staged_handles.clear();
        if self.scene.is_some() && self.phase != Phase::Loading {
            self.navigation_failed(phase, message);
        } else {
            self.fail(event_loop, message);
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, message: String) {
        self.failure.get_or_insert(message);
        event_loop.exit();
    }
}

impl ApplicationHandler<LoadEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let fullscreen = settings_scene::fullscreen_at(&settings_scene::settings_data_path())
            .unwrap_or_else(|e| {
                eprintln!("Settings: {e}");
                false
            });
        let attributes = Window::default_attributes()
            .with_fullscreen(fullscreen.then_some(winit::window::Fullscreen::Borderless(None)))
            .with_title(WINDOW_TITLE)
            .with_window_icon(load_window_icon());
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                self.fail(event_loop, format!("Window creation failed: {error}"));
                return;
            }
        };
        match WindowDevice::new(Arc::clone(&window)) {
            Ok(renderer) => self.renderer = Some(renderer),
            Err(error) => {
                self.fail(event_loop, format!("Renderer creation failed: {error}"));
                return;
            }
        }
        self.window = Some(window);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: LoadEvent) {
        match event {
            LoadEvent::Saves(id, result) => {
                if id == self.save_request
                    && let Some(browser) = &mut self.save_browser
                {
                    if let Ok(catalog) = &result {
                        eprintln!(
                            "Continue Game: {} saves, {} skipped",
                            catalog.saves.len(),
                            catalog.skipped
                        );
                    }
                    browser.result = Some(result);
                }
            }
            LoadEvent::Progress(message) => eprintln!("{message}"),
            LoadEvent::Fraction(title, fraction) => {
                self.loading_fraction = fraction;
                self.loading_title.clone_from(&title);
                if let Some(scene) = &mut self.scene
                    && let Some(loading) = &mut scene.loading
                {
                    loading.update_progress(title, fraction);
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
            }
            LoadEvent::Ready(phase, scene) => self.pending.push_back((phase, *scene)),
            LoadEvent::GuidIndex(index) => {
                let _ = GUID_INDEX.set(index);
            }
            LoadEvent::NavigationFailed(phase, error) => self.navigation_failed(phase, error),
            LoadEvent::Failed(error) => {
                self.fail(event_loop, format!("Loading failed: {error}"));
            }
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some((phase, scene, _)) = self.upload.take() {
            self.pending.push_front((phase, scene));
        }
        if let Some(mut scene) = self.scene.take() {
            if let Some(animation) = &mut scene.animation {
                animation.last = None;
            }
            let phase = std::mem::take(&mut self.phase);
            self.pending.push_front((phase, scene));
        }
        self.objects.clear();
        self.next_objects.clear();
        self.scene_handle_cache.clear();
        self.active_handles.clear();
        self.staged_handles.clear();
        self.ui_textures = UiTextures::default();
        self.hits.clear();
        self.images.clear();
        self.pressed = None;
        self.menu_pressed = None;
        self.scene_presented = false;
        self.renderer = None;
        self.window = None;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window.as_ref().map(|window| window.id()) != Some(id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput { event, .. } if self.save_browser.is_some() => {
                if event.state.is_pressed()
                    && let winit::keyboard::Key::Named(key) = event.logical_key
                    && !(event.repeat
                        && matches!(
                            key,
                            winit::keyboard::NamedKey::Escape | winit::keyboard::NamedKey::Enter
                        ))
                    && self
                        .save_browser
                        .as_mut()
                        .is_some_and(|browser| browser.key(key))
                {
                    self.save_browser = None;
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed()
                    && event.logical_key
                        == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape) =>
            {
                if event.repeat {
                    return;
                }
                if self.reset_open && !self.navigation_pending {
                    self.show_reset(false);
                } else if !self.navigation_pending && self.status_message.take().is_none() {
                    self.return_to_menu();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.shift_down = modifiers.state().shift_key()
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if self.phase == Phase::Settings
                && self.scene_presented
                && !self.navigation_pending
                && event.state.is_pressed()
                && self.pressed.is_none() =>
            {
                use winit::keyboard::{Key::Named, NamedKey::*};
                match event.logical_key {
                    Named(F11) if !event.repeat && !self.reset_open => {
                        self.draft_fullscreen = !self.draft_fullscreen;
                        self.status_message = None;
                    }
                    Named(Tab) => self.move_settings_focus(self.shift_down),
                    Named(ArrowUp) => self.move_settings_focus(true),
                    Named(ArrowDown) => self.move_settings_focus(false),
                    Named(Enter | Space) if !event.repeat => {
                        if let Some(i) = self.settings_focus
                            && self.hits.iter().any(|(_, id)| *id == i)
                        {
                            self.activate_canvas_button(i);
                        }
                    }
                    _ => (),
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = Some([position.x as f32, position.y as f32]);
                if self.trace_menu_hits
                    && self.scene_presented
                    && !self.navigation_pending
                    && let Some(i) = self.menu_hit()
                    && let Some(button) = self.scene.as_ref().and_then(|s| s.menu_buttons.get(i))
                {
                    eprintln!("Menu hit: {} at {},{}", button.name, position.x, position.y);
                }
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                if let Some(browser) = &mut self.save_browser {
                    browser.cancel_press();
                }
                self.pointer = None;
                self.pressed = None;
                self.menu_pressed = None;
            }
            WindowEvent::MouseInput {
                state,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                if self.navigation_pending || !self.scene_presented {
                    return;
                }
                if let Some(browser) = &mut self.save_browser
                    && let Some(window) = &self.window
                {
                    let size = window.inner_size();
                    if browser.pointer(
                        [size.width as f32, size.height as f32],
                        self.pointer,
                        state.is_pressed(),
                    ) {
                        self.save_browser = None;
                    }
                    return;
                }
                let hit = self.hit();
                if state.is_pressed() {
                    if self.phase == Phase::Settings && hit.is_some() {
                        self.settings_focus = hit;
                    }
                    self.status_message = None;
                    self.menu_pressed = self.menu_hit();
                    self.pressed = if self.menu_pressed.is_none() {
                        self.hit()
                    } else {
                        None
                    };
                } else if let Some(index) = self.menu_pressed.take()
                    && self.menu_hit() == Some(index)
                    && let Some(scene) = &mut self.scene
                    && let Some(button) = scene.menu_buttons.get(index)
                {
                    match button.name.as_str() {
                        "Settings" | "Credits" | "New Game" => {
                            if let Some((_, phase)) = menu_scene_destination(&button.name) {
                                self.request_scene(phase);
                            }
                        }
                        "Back" | "Start Game" => {
                            if self.trace_menu_hits {
                                eprintln!("Menu activation: {}", button.name);
                            }
                            let to_game_modes = button.name == "Start Game";
                            if let Some(menu) = &mut scene.menu {
                                menu.go_to_stage(usize::from(to_game_modes));
                            }
                            let root_for = |names: &[&str]| {
                                scene
                                    .menu_buttons
                                    .iter()
                                    .find(|candidate| names.contains(&candidate.name.as_str()))
                                    .map(|candidate| candidate.root)
                            };
                            if let (Some(animation), Some(stage_one), Some(stage_two)) = (
                                &mut scene.animation,
                                root_for(&["Start Game", "Settings", "Credits"]),
                                root_for(&["New Game", "Back", "Training", "Scenarios"]),
                            ) {
                                let _ = animation.graph.set_active(stage_one, !to_game_modes);
                                let _ = animation.graph.set_active(stage_two, to_game_modes);
                            }
                        }
                        "Continue Game" => {
                            self.status_message = None;
                            if let Some(proxy) = self.proxy.clone() {
                                self.save_request += 1;
                                let id = self.save_request;
                                self.save_browser = Some(save_browser::Browser::default());
                                std::thread::spawn(move || {
                                    let _ = proxy
                                        .send_event(LoadEvent::Saves(id, save_browser::scan()));
                                });
                            }
                        }
                        other => {
                            self.status_message =
                                Some(format!("{other} is unavailable in this client build."));
                            eprintln!(
                                "Main menu: {other} clicked; this game flow is not implemented"
                            );
                        }
                    }
                } else if let Some(index) = self.pressed.take()
                    && hit == Some(index)
                {
                    self.activate_canvas_button(index);
                }
            }
            WindowEvent::Resized(_) => {
                self.pressed = None;
                self.menu_pressed = None;
                self.hits.clear();
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(scene) = &mut self.scene
                    && let Some(path) = &mut scene.cutscene
                    && path.advance(&mut scene.cameras, Instant::now())
                {
                    self.return_to_menu();
                }
                if let (Some(renderer), Some(scene), Some(window)) =
                    (&mut self.renderer, &mut self.scene, &self.window)
                {
                    if let Some(menu) = &mut scene.menu {
                        let now = Instant::now();
                        let elapsed = scene
                            .animation
                            .as_ref()
                            .and_then(|a| a.last)
                            .map_or(1.0 / 60.0, |last| now.duration_since(last).as_secs_f64());
                        menu.advance(elapsed, &mut scene.cameras);
                    }
                    if let Some(animation) = &mut scene.animation {
                        let now = Instant::now();
                        let elapsed = animation
                            .last
                            .replace(now)
                            .map_or(0.0, |last| now.duration_since(last).as_secs_f64());
                        animation.advance(elapsed);
                        for object in &mut self.objects {
                            if let Some(index) = object.node_index {
                                object.world_matrix = animation.graph.nodes[index].world_matrix;
                            }
                        }
                        for camera in &mut scene.cameras {
                            if scene
                                .menu
                                .as_ref()
                                .is_some_and(|menu| menu.camera_id() == camera.component_id)
                            {
                                continue;
                            }
                            if let Some(index) = animation.by_transform.get(&camera.transform_id) {
                                let node = &animation.graph.nodes[*index];
                                camera.world_matrix = node.world_matrix;
                                camera.active_in_hierarchy = node.active_in_hierarchy;
                            }
                        }
                    }
                    let size = window.inner_size();
                    let mut count = 0;
                    if size.width > 0 && size.height > 0 {
                        let aspect = size.width as f32 / size.height as f32;
                        for camera in scene
                            .cameras
                            .iter()
                            .filter(|camera| camera.enabled && camera.active_in_hierarchy)
                        {
                            if count >= 32 {
                                self.fail(
                                    event_loop,
                                    "Too many active cameras (maximum 32)".into(),
                                );
                                return;
                            }
                            self.opaque[count].clear();
                            self.transparent[count].clear();
                            // Opaque objects need no ordering (depth buffer
                            // resolves them); only transparent ones are sorted
                            // back-to-front. This avoids an O(N log N) sort of
                            // the whole set per camera per frame.
                            self.order.clear();
                            self.order.extend(
                                self.objects
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, o)| o.transparent)
                                    .map(|(i, _)| i),
                            );
                            self.order.sort_unstable_by(|&a, &b| {
                                let distance = |index: usize| -> f64 {
                                    (0..3)
                                        .map(|axis| {
                                            (self.objects[index].world_matrix[axis][3]
                                                - camera.world_matrix[axis][3])
                                                .powi(2)
                                        })
                                        .sum()
                                };
                                distance(b).total_cmp(&distance(a))
                            });
                            // Opaque first (unsorted), then sorted transparent.
                            for object in self.objects.iter().filter(|o| !o.transparent) {
                                let active = scene.animation.as_ref().is_none_or(|animation| {
                                    animation
                                        .graph
                                        .nodes
                                        .iter()
                                        .find(|node| node.game_object_id == object.owner)
                                        .is_none_or(|node| node.active_in_hierarchy)
                                });
                                if active
                                    && camera.culling_mask & (1_u32 << object.layer) != 0
                                    && let Some(mvp) = camera::model_view_projection(
                                        camera,
                                        object.world_matrix,
                                        aspect,
                                    )
                                {
                                    self.opaque[count].push(Draw {
                                        scene: object.handle,
                                        mvp,
                                    });
                                }
                            }
                            for &index in &self.order {
                                let object = &self.objects[index];
                                let active = scene.animation.as_ref().is_none_or(|animation| {
                                    animation
                                        .graph
                                        .nodes
                                        .iter()
                                        .find(|node| node.game_object_id == object.owner)
                                        .is_none_or(|node| node.active_in_hierarchy)
                                });
                                if active
                                    && camera.culling_mask & (1_u32 << object.layer) != 0
                                    && let Some(mvp) = camera::model_view_projection(
                                        camera,
                                        object.world_matrix,
                                        aspect,
                                    )
                                {
                                    self.transparent[count].push(Draw {
                                        scene: object.handle,
                                        mvp,
                                        // TMP world labels are generated at their serialized
                                        // positions. Keep them visible until the camera-stage
                                        // transition is wired to the exact Unity fade timing.
                                    });
                                }
                            }
                            count += 1;
                        }
                    }
                    let mut cameras: [CameraDraws<'_>; 32] = std::array::from_fn(|_| CameraDraws {
                        clear_flags: 4,
                        background_color: [0.0; 4],
                        opaque: &[],
                        transparent: &[],
                    });
                    if count > cameras.len() {
                        self.fail(event_loop, format!("Too many active cameras: {count}"));
                        return;
                    }
                    for (i, (camera, source)) in cameras
                        .iter_mut()
                        .take(count)
                        .zip(
                            scene
                                .cameras
                                .iter()
                                .filter(|camera| camera.enabled && camera.active_in_hierarchy),
                        )
                        .enumerate()
                    {
                        *camera = CameraDraws {
                            clear_flags: source.clear_flags,
                            background_color: source.background_color,
                            opaque: &self.opaque[i],
                            transparent: &self.transparent[i],
                        };
                    }
                    build_ui(
                        scene,
                        self.reset_open,
                        [size.width as f32, size.height as f32],
                        &self.ui_textures,
                        &mut self.images,
                        &mut self.hits,
                    );
                    if self.phase == Phase::Settings && !self.navigation_pending {
                        let focused = self
                            .hits
                            .iter()
                            .find(|(_, i)| Some(*i) == self.settings_focus)
                            .or_else(|| {
                                self.hits.iter().min_by(|(a, _), (b, _)| {
                                    a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))
                                })
                            });
                        if let Some((_, i)) = focused {
                            self.settings_focus = Some(*i);
                        }
                        if let Some(&(r, _)) = focused
                            && let Some(font) = scene.canvas.fonts.first()
                            && let Some(&texture) = self.ui_textures.fonts.first()
                        {
                            for (x, y, width, height) in [
                                (r.x, r.y, r.width, 2.),
                                (r.x, r.y + r.height - 2., r.width, 2.),
                                (r.x, r.y, 2., r.height),
                                (r.x + r.width - 2., r.y, 2., r.height),
                            ] {
                                self.images.push(OverlayImage {
                                    texture,
                                    uv: font.solid_uv(),
                                    rect: OverlayRect {
                                        x,
                                        y,
                                        width,
                                        height,
                                        color: [1., 0.8, 0.2, 1.],
                                    },
                                });
                            }
                        }
                    }
                    let display_hint = (self.phase == Phase::Settings && !self.reset_open)
                        .then_some(if self.draft_fullscreen {
                            "F11: Fullscreen | Apply or OK to save"
                        } else {
                            "F11: Windowed | Apply or OK to save"
                        });
                    if let Some(message) = self.status_message.as_deref().or(display_hint)
                        && let Some(font) = scene.canvas.fonts.first()
                        && let Some(&texture) = self.ui_textures.fonts.first()
                    {
                        let width = (size.width as f32).min(720.);
                        let rect = OverlayRect {
                            x: (size.width as f32 - width) * 0.5,
                            y: 12.,
                            width,
                            height: 36.,
                            color: [0.02, 0.02, 0.03, 0.9],
                        };
                        self.images.push(OverlayImage {
                            texture,
                            rect,
                            uv: font.solid_uv(),
                        });
                        font.text(
                            &mut self.images,
                            texture,
                            OverlayRect {
                                y: 18.,
                                height: 24.,
                                color: [1.; 4],
                                ..rect
                            },
                            message,
                        );
                    }
                    let mut browser_drawn = false;
                    if let Some(browser) = &self.save_browser
                        && let Some(font) = scene.canvas.fonts.first()
                        && let Some(&texture) = self.ui_textures.fonts.first()
                    {
                        browser.draw(
                            [size.width as f32, size.height as f32],
                            font,
                            texture,
                            &mut self.images,
                        );
                        browser_drawn = true;
                    }
                    if let Err(error) = self.ui_textures.sync_fonts(renderer, &scene.canvas.fonts) {
                        self.fail(event_loop, format!("Font atlas upload failed: {error}"));
                        return;
                    }
                    match renderer.present_cameras_with_ui(
                        [0.0, 0.0, 0.0, 1.0],
                        &cameras[..count],
                        &[],
                        &self.images,
                    ) {
                        Ok(FrameStatus::Presented) if !self.scene_presented => {
                            if let Err(error) = renderer.unload_scenes(&self.active_handles) {
                                self.fail(
                                    event_loop,
                                    format!("GPU scene retirement failed: {error}"),
                                );
                                return;
                            }
                            self.active_handles = std::mem::take(&mut self.staged_handles);
                            self.scene_presented = true;
                            if self.pending.is_empty() {
                                self.navigation_pending = false;
                            }
                            if self.phase == Phase::Loading
                                && let Some(continue_loading) = self.loading_continue.take()
                            {
                                let _ = continue_loading.send(());
                            }
                            eprintln!(
                                "First frame: {:?}; {count} cameras, {} UI quads",
                                self.phase,
                                self.images.len()
                            );
                        }
                        Ok(FrameStatus::Presented) if browser_drawn => {
                            if self.trace_menu_hits
                                && let Some(browser) = &mut self.save_browser
                            {
                                browser.trace_presented();
                            }
                        }
                        Ok(FrameStatus::Presented) if self.reset_presented != self.reset_open => {
                            self.reset_presented = self.reset_open;
                            eprintln!(
                                "Settings: reset dialog visible={}; buttons={}",
                                self.reset_open,
                                self.hits.len()
                            );
                        }
                        Ok(status) => {
                            let _ = status; // suboptimal/resize transitions are normal
                        }
                        Err(error) => {
                            self.fail(event_loop, format!("Presentation failed: {error}"))
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.renderer.is_some()
            && (self.scene.is_none() || self.scene_presented)
            && self.upload.is_none()
            && let Some((phase, scene)) = self.pending.pop_front()
        {
            self.next_objects.clear();
            self.scene_handle_cache.clear();
            self.upload = Some((phase, scene, 0));
        }
        if let (Some(renderer), Some((phase, scene, index))) =
            (&mut self.renderer, &mut self.upload)
        {
            let phase = *phase;
            if let Some(draw) = scene.draws.get(*index) {
                // 3.7: dedup GPU buffers — identical (mesh, submesh, texture)
                // draws share one handle instead of re-uploading vertices/texture.
                let key = (draw.mesh_index, draw.submesh_index, draw.texture_index);
                let handle = match self.scene_handle_cache.get(&key) {
                    Some(&existing) => existing,
                    None => {
                        let Some(texture) = scene.meshes.textures.get(draw.texture_index) else {
                            self.upload_failed(
                                event_loop,
                                phase,
                                "Draw references a missing texture".into(),
                            );
                            return;
                        };
                        match renderer.load_scene(
                            &draw.vertices,
                            &draw.indices,
                            texture.width,
                            texture.height,
                            &texture.rgba,
                        ) {
                            Ok(handle) => {
                                self.staged_handles.push(handle);
                                self.scene_handle_cache.insert(key, handle);
                                handle
                            }
                            Err(error) => {
                                self.upload_failed(
                                    event_loop,
                                    phase,
                                    format!("GPU upload failed: {error}"),
                                );
                                return;
                            }
                        }
                    }
                };
                self.next_objects.push(RenderObject {
                    node_index: scene.animation.as_ref().and_then(|animation| {
                        animation.by_game_object.get(&draw.game_object_id).copied()
                    }),
                    owner: draw.game_object_id,
                    handle,
                    world_matrix: draw.world_matrix,
                    layer: draw.layer,
                    transparent: draw.transparent,
                });
                *index += 1;
            } else if self.scene.is_none() || self.scene_presented {
                let (phase, mut scene, _) = self.upload.take().unwrap();
                match UiTextures::upload(renderer, &scene, &mut self.staged_handles) {
                    Ok(textures) => {
                        eprintln!(
                            "UI upload: {} canvas textures, {} font textures, {} elements",
                            textures.canvas.len(),
                            textures.fonts.len(),
                            scene.canvas.elements.len()
                        );
                        self.ui_textures = textures;
                    }
                    Err(error) => {
                        self.upload_failed(event_loop, phase, format!("UI upload failed: {error}"));
                        return;
                    }
                }
                std::mem::swap(&mut self.objects, &mut self.next_objects);
                let mut images = 0;
                let mut buttons = 0;
                for element in &scene.canvas.elements {
                    match &element.graphic {
                        canvas::Graphic::Image(_) | canvas::Graphic::LoadingScreen => images += 1,
                        canvas::Graphic::Text(text, ..) => images += text.chars().count(),
                        canvas::Graphic::Button { .. } => buttons += 1,
                    }
                }
                self.images = Vec::with_capacity(images);
                self.hits = Vec::with_capacity(buttons);
                self.reset_open = false;
                self.reset_presented = false;
                self.save_browser = None;
                self.draft_fullscreen = self
                    .window
                    .as_ref()
                    .is_some_and(|w| w.fullscreen().is_some());
                self.settings_focus = None;
                self.pressed = None;
                let _ = phase; // scene diagnostics flow through LoadEvent, not stderr
                self.opaque = (0..scene.cameras.len())
                    .map(|_| Vec::with_capacity(self.objects.len()))
                    .collect();
                self.transparent = (0..scene.cameras.len())
                    .map(|_| Vec::with_capacity(self.objects.len()))
                    .collect();
                self.order = Vec::with_capacity(self.objects.len());
                self.phase = phase;
                self.menu_pressed = None;
                self.status_message = None;
                if let Some(loading) = &mut scene.loading {
                    loading.update_progress(self.loading_title.clone(), self.loading_fraction);
                }
                self.scene_presented = false;
                self.scene = Some(scene);
            }
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}
#[cfg(test)]
#[allow(clippy::items_after_test_module)] // `fn main` is the binary entry point; tests follow it in file order.
mod tests {
    #[allow(unused_imports)]
    use super::runtime::ScriptRuntime;
    use super::{
        Phase, can_return_to_menu, menu_scene_destination, return_scene_destination,
        select_menu_environment, stage,
    };
    use ksp_assets::{
        scene_graph::SceneGraph,
        unity::{self, Scene},
    };
    use rustydotnet::values::Value;

    #[test]
    #[ignore = "external input: requires a KSP install with original scene assets"]
    fn debug_ksploading_canvas_drops() {
        let root =
            ksp_assets::install_root().expect("external KSP input unavailable: configure KSP_DIR");
        let index = ksp_assets::guid::GuidIndex::scan(root.join("Assets"))
            .expect("external KSP Assets directory must be readable");
        for scene_name in ["ksploading", "kspMainMenu"] {
            let path = root
                .join("Assets/_Scenes")
                .join(format!("{scene_name}.unity"));
            let text = std::fs::read_to_string(&path).unwrap();
            let scene = ksp_assets::unity::Scene::from_documents(
                ksp_assets::unity::parse_as(&text, &format!("{scene_name}.unity")).unwrap(),
            )
            .unwrap();
            let assets = ksp_assets::SceneAssets::collect(&scene, &index, |_, _| {}).unwrap();
            let mut img_keep = 0;
            let mut img_drop = 0;
            for c in &assets.ui.components {
                let name = c.raw["GameObject"]["m_Name"].as_str().unwrap_or("?");
                match c.kind {
                    ksp_assets::ui::ComponentKind::Image
                    | ksp_assets::ui::ComponentKind::RawImage => {
                        let sg = c.raw["MonoBehaviour"]["m_Sprite"]["guid"].as_str();
                        let tg = c.raw["MonoBehaviour"]["m_Texture"]["guid"].as_str();
                        if sg.is_none() && tg.is_none() {
                            img_drop += 1;
                        } else {
                            img_keep += 1;
                            eprintln!(
                                "  {scene_name} id={} name={name} sprite={sg:?} tex={tg:?}",
                                c.file_id
                            );
                        }
                    }
                    _ => {}
                }
            }
            eprintln!(
                "{scene_name}: image/rawimg with texture guid kept={img_keep} dropped(empty)={img_drop}"
            );
        }
    }

    #[test]
    fn pending_dialog_cancel_focus_survives_input_before_layout() {
        let mut app = super::App {
            settings_focus: Some(7),
            reset_open: true,
            ..Default::default()
        };
        app.move_settings_focus(false);
        assert_eq!(app.settings_focus, Some(7));
    }

    #[test]
    #[ignore = "external input: requires a KSP install and recovered settings data"]
    fn settings_cancel_hit_matches_expanded_controller_at_multiple_resolutions() {
        use super::{App, canvas, settings_scene};
        use ksp_assets::{SceneAssets, guid::GuidIndex};
        let root =
            ksp_assets::install_root().expect("external KSP input unavailable: configure KSP_DIR");
        let settings_data = settings_scene::settings_data_path();
        assert!(
            settings_data.is_file(),
            "external settings recovery data unavailable: expected {}",
            settings_data.display()
        );
        let assets = root.join("Assets");
        let index = GuidIndex::scan(&assets).unwrap();
        let yaml =
            std::fs::read_to_string(assets.join("_Scenes").join(Phase::Settings.file())).unwrap();
        let source = Scene::from_documents(unity::parse(&yaml).unwrap()).unwrap();
        let scene = settings_scene::expand_settings_scene(&source, &index).unwrap();
        let mut dialog = None;
        let assets = SceneAssets::try_collect(&scene, &index, |scene, graph| {
            let screen = scene
                .documents()
                .iter()
                .find(|doc| doc.data["GameObject"]["m_Name"].as_str() == Some("Screen"))
                .unwrap();
            graph.set_active(screen.file_id, true)?;
            dialog = settings_scene::prepare_dialog(scene, &index, graph);
            Ok(())
        })
        .unwrap();
        let cancel = settings_scene::cancel_button(&assets.documents, &index).unwrap();
        let apply = settings_scene::apply_button(&assets.documents, &index).unwrap();
        let accept = settings_scene::accept_button(&assets.documents, &index).unwrap();
        let dialog = dialog.expect("missing Reset dialog");
        let revert = settings_scene::revert_button(&assets.documents, &index).unwrap();
        let canvas = canvas::Canvas::collect(&assets, &index);
        for (w, h) in [(800., 600.), (1920., 1080.)] {
            let mut app = App::default();
            let mut modal = Vec::new();
            for (i, element) in canvas.elements.iter().enumerate() {
                if matches!(element.graphic, canvas::Graphic::Button { .. }) {
                    if dialog.elements.contains(&element.id) {
                        modal.push(element.id);
                        continue;
                    }
                    app.hits.push((element.rect(w, h), i));
                }
            }
            assert_eq!(app.hits.len(), 5);
            assert_eq!(modal.len(), 2);
            assert!(modal.contains(&dialog.dismiss) && modal.contains(&dialog.confirm));
            let mut visited = std::collections::HashSet::new();
            for _ in 0..5 {
                app.move_settings_focus(false);
                let i = app.settings_focus.unwrap();
                let r = canvas.elements[i].rect(w, h);
                app.pointer = Some([r.x + r.width / 2., r.y + r.height / 2.]);
                assert_eq!(app.hit(), Some(i));
                assert!(visited.insert(canvas.elements[i].id));
            }
            assert!(
                [accept, apply, cancel, revert, dialog.open]
                    .iter()
                    .all(|id| visited.contains(id))
            );
            let last = app.settings_focus;
            app.move_settings_focus(false);
            app.move_settings_focus(true);
            assert_eq!(app.settings_focus, last);
            app.pointer = Some([55., h - 82.]);
            assert_eq!(canvas.elements[app.hit().unwrap()].id, cancel);
            app.pointer = Some([55., h - 64.]);
            assert_eq!(app.hit(), None);
        }
    }

    #[test]
    fn original_credits_menu_route_and_escape_return_are_reachable() {
        let (scene_name, phase) = menu_scene_destination("Credits").unwrap();
        assert_eq!(scene_name, "kspcredits.unity");
        assert_eq!(phase, Phase::Credits);
        assert!(can_return_to_menu(&phase));

        let (return_scene, return_phase) = return_scene_destination(&phase).unwrap();
        assert_eq!(return_scene, "kspMainMenu.unity");
        assert_eq!(return_phase, Phase::MainMenu);
        assert!(return_scene_destination(&return_phase).is_none());
        assert_eq!(menu_scene_destination("made-up").map(|route| route.0), None);
    }

    #[test]
    fn window_title_remains_unchanged() {
        assert_eq!(super::WINDOW_TITLE, "Kernel Space Program");
    }

    #[test]
    #[ignore = "external input: requires the original KSP main menu scene"]
    fn original_rotato_fixed_step_and_hierarchy() {
        let root =
            ksp_assets::install_root().expect("external KSP input unavailable: configure KSP_DIR");
        let path = root.join("Assets/_Scenes/kspMainMenu.unity");
        let input = std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!(
                "external KSP scene unavailable at {}: {error}",
                path.display()
            )
        });
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let mut graph = SceneGraph::from_scene(&scene).unwrap();
        graph.set_active(171, true).unwrap();
        let parent = graph
            .nodes
            .iter()
            .find(|node| node.game_object_id == 155)
            .unwrap()
            .clone();
        let mut child_node = parent.clone();
        child_node.game_object_id = -1;
        child_node.transform_id = -1;
        child_node.parent = Some(parent.transform_id);
        child_node.world_matrix =
            ksp_assets::scene_graph::multiply(parent.world_matrix, child_node.local_matrix);
        graph.nodes.push(child_node);
        let mut animation = super::Animation::new(&scene, graph).unwrap();
        let index = animation
            .graph
            .nodes
            .iter()
            .position(|node| node.game_object_id == 155)
            .unwrap();
        assert_eq!(animation.speeds[index], -0.01);
        let before = animation.graph.nodes[index].local_rotation;
        let child = animation
            .graph
            .nodes
            .iter()
            .position(|node| node.parent == Some(animation.graph.nodes[index].transform_id))
            .unwrap();
        let old_world = animation.graph.nodes[child].world_matrix;
        animation.advance(0.019);
        assert_eq!(animation.graph.nodes[index].local_rotation, before);
        animation.advance(0.001);
        assert_ne!(animation.graph.nodes[index].local_rotation, before);
        assert_ne!(animation.graph.nodes[child].world_matrix, old_world);
    }

    #[test]
    #[ignore = "external input: requires the original KSP main menu scene"]
    fn stripped_bindings_recover_the_unique_animated_environment() {
        let root =
            ksp_assets::install_root().expect("external KSP input unavailable: configure KSP_DIR");
        let path = root.join("Assets/_Scenes/kspMainMenu.unity");
        let input = std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!(
                "external KSP scene unavailable at {}: {error}",
                path.display()
            )
        });
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let mut graph = SceneGraph::from_scene(&scene).unwrap();
        let root = graph
            .nodes
            .iter_mut()
            .find(|n| n.game_object_id == 171)
            .unwrap();
        assert!(!root.active_in_hierarchy);
        root.name = "renamed".into();
        let diagnostics = select_menu_environment(&scene, &mut graph);
        assert!(
            diagnostics
                .iter()
                .any(|message| message.contains("camPivots"))
        );
        let root = graph
            .nodes
            .iter()
            .find(|n| n.game_object_id == 171)
            .unwrap();
        assert!(root.active_in_hierarchy);
        let cameras = graph.cameras(&scene).unwrap();
        let active = cameras
            .iter()
            .filter(|camera| camera.enabled && camera.active_in_hierarchy)
            .map(|camera| camera.component_id)
            .collect::<Vec<_>>();
        assert!(active.contains(&1786));
        assert!(
            !active.contains(&1785),
            "stage 2 camera must remain inactive"
        );
        assert_eq!(
            cameras
                .iter()
                .filter(|camera| camera.enabled && camera.active_in_hierarchy)
                .filter(|camera| camera.culling_mask & (1 << 15) != 0)
                .count(),
            1,
            "only one camera may draw the selected Kerbin"
        );
        let script = scene.document(2349).unwrap();
        assert!(script.data["MonoBehaviour"]["camPivots"].is_badvalue());
        assert!(script.data["MonoBehaviour"]["landscapeCamera"].is_badvalue());
    }

    #[test]
    #[ignore = "external input: requires the original KSP main menu scene"]
    fn serialized_starting_area_is_used_without_name_matching() {
        let root =
            ksp_assets::install_root().expect("external KSP input unavailable: configure KSP_DIR");
        let path = root.join("Assets/_Scenes/kspMainMenu.unity");
        let input = std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!(
                "external KSP scene unavailable at {}: {error}",
                path.display()
            )
        });
        let marker = "m_Script: {fileID: 11500000, guid: d981c5578599edd6e4c118844d28a503, type: 3}\n  m_Name:\n  m_EditorClassIdentifier:";
        assert!(input.contains(marker));
        let input = input.replacen(
            marker,
            &format!("{marker}\n  startingArea: {{fileID: 171}}"),
            1,
        );
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let mut graph = SceneGraph::from_scene(&scene).unwrap();
        graph
            .nodes
            .iter_mut()
            .find(|node| node.game_object_id == 171)
            .unwrap()
            .name = "renamed".into();
        select_menu_environment(&scene, &mut graph);
        assert!(
            graph
                .nodes
                .iter()
                .find(|node| node.game_object_id == 171)
                .unwrap()
                .active_in_hierarchy
        );
    }

    #[test]
    fn stage_reports_start_then_completion_and_returns_value() {
        let mut messages = Vec::new();
        let value = stage(|message| messages.push(message), "read", || Ok::<_, ()>(42));
        assert_eq!(value, Ok(42));
        assert_eq!(messages[0], "read: started");
        assert!(messages[1].starts_with("read: completed in "));
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn stage_reports_failure_without_claiming_completion() {
        let mut messages = Vec::new();
        let result = stage(
            |message| messages.push(message),
            "parse",
            || Err::<(), _>("bad input"),
        );
        assert_eq!(result, Err("bad input"));
        assert_eq!(messages[0], "parse: started");
        assert!(messages[1].starts_with("parse: failed in "));
        assert_eq!(messages.len(), 2);
    }

    /// Diagnostic dump: print LoadingScreen's Awake CIL with every metadata
    /// token resolved to a human-readable member name. Run with
    /// `cargo test -p ksp_client dump_loading_screen_awake -- --nocapture`.
    #[test]
    #[ignore = "external input: requires KSP_DIR and Assembly-CSharp.dll"]
    fn dump_loading_screen_awake() {
        use rustydotnet::assembly::Assembly;
        use rustydotnet::il::{MethodBody, Operand};
        use rustydotnet::md_tables::{TableId, token_rid, token_table};

        let dll = crate::ksp_install::managed_assembly()
            .expect("external KSP input unavailable: set KSP_DIR to the KSP export root");
        let name = dll.to_string_lossy().into_owned();
        let data = std::fs::read(&dll).unwrap_or_else(|error| {
            panic!(
                "external Assembly-CSharp.dll unavailable at {}: {error}",
                dll.display()
            )
        });
        let asm = Assembly::load_bytes(data, &name).unwrap();
        let td = asm.find_typedef_by_fullname("LoadingScreen").unwrap();
        let target = std::env::var("DUMP_METHOD").unwrap_or_else(|_| "Awake".into());
        let _ = &target; // also used by dump_tmp_onenable below
        let awake = asm.find_method(td, &target).unwrap().unwrap();
        let row = asm.md.methoddef_row(&asm.pe, awake).unwrap();
        let body = MethodBody::decode(&asm.pe, row.rva).unwrap();

        let describe = |token: u32| -> String {
            let table = token_table(token);
            let rid = token_rid(token);
            match table {
                Some(TableId::MemberRef) => {
                    let mr = asm.md.memberref_row(&asm.pe, rid).unwrap();
                    let cls = match mr.class {
                        (TableId::TypeRef, tr) => {
                            let t = asm.md.typeref_row(&asm.pe, tr).unwrap();
                            format!("{}.{}", t.namespace, t.name)
                        }
                        (tab, r) => format!("{tab:?}#{r}"),
                    };
                    format!("{cls}::{}", mr.name)
                }
                Some(TableId::Field) => {
                    let f = asm.md.field_row(&asm.pe, rid).unwrap();
                    format!("field {}", f.name)
                }
                Some(TableId::MethodDef) => {
                    let m = asm.md.methoddef_row(&asm.pe, rid).unwrap();
                    format!("MethodDef {}", m.name)
                }
                Some(TableId::TypeRef) => {
                    let t = asm.md.typeref_row(&asm.pe, rid).unwrap();
                    format!("{}.{}", t.namespace, t.name)
                }
                Some(TableId::TypeSpec) => "TypeSpec".to_string(),
                _ => format!("token 0x{token:08X}"),
            }
        };

        println!("== LoadingScreen.{target} (rid {awake}) ==");
        for ins in &body.instrs {
            let extra = match ins.operand {
                Operand::Token(t) => format!("  ; {}", describe(t)),
                _ => String::new(),
            };
            println!(
                "IL_{:04X}: {:?} {:?}{}",
                ins.offset, ins.op, ins.operand, extra
            );
        }
    }

    /// Research probe (Stage 4 prep): dump every method of the
    /// `LoadingScreen/<LoadSystems>d__` async state machine with all metadata
    /// tokens resolved. Needs `nestedclass_row` in rustydotnet's Metadata, so
    /// it is ignored until that lands upstream; the original body is in the
    /// session history of Stage 3.2.
    #[test]
    #[ignore = "research probe; requires rustydotnet nestedclass_row"]
    fn dump_loadsystems_machine() {}

    /// End-to-end proof of the interpreter bridge: load the real
    /// `Assembly-CSharp.dll`, instantiate `LoadingScreen`, and run its `Awake`
    /// through the Unity host hook. Requires a local KSP install configured
    /// with `KSP_DIR`; this is the canary for which host icalls `Awake` still
    /// needs — run it and read `unhandled`.
    #[test]
    #[ignore = "external input: requires KSP_DIR and Assembly-CSharp.dll"]
    fn loading_screen_awake_runs_through_interpreter() {
        use super::runtime::ScriptRuntime;

        let managed = crate::ksp_install::managed_assembly()
            .expect("external KSP input unavailable: set KSP_DIR to the KSP export root");
        let app_root = crate::ksp_install::app_root()
            .expect("KSP application root must resolve when managed assembly is available");
        let mut rt = match ScriptRuntime::load(&managed, app_root) {
            Ok(rt) => rt,
            Err(e) => panic!("runtime load failed: {e}"),
        };

        let this = match rt.instantiate("LoadingScreen") {
            Ok(Some(this)) => this,
            Ok(None) => panic!("LoadingScreen type not found in assembly"),
            Err(e) => panic!("instantiate failed: {e}"),
        };

        // Helper: run Awake and, on error, dump the last CIL instructions.
        let run_and_explain = |rt: &mut ScriptRuntime, this: &Value| -> Result<bool, String> {
            rt.vm_proxy_set_trace(true);
            let r = rt.invoke_message("LoadingScreen", this, "Awake");
            if r.is_err() {
                rt.dump_trace(30);
            }
            r
        };

        // `LoadingScreen` is serialized empty in ksploading.unity: tipsText,
        // scrollBar, scrollBarText, scrollBarTextMasked, screenImage are all
        // null. The real Awake dereferences them immediately, so first we prove
        // the empty instance raises a faithful NullReferenceException…
        let empty_outcome = run_and_explain(&mut rt, &this);
        let _ = rt.take_effects();
        match empty_outcome {
            Err(e) => assert!(
                e.contains("NullReferenceException"),
                "empty instance must NRE on tipsText, got: {e}"
            ),
            Ok(_) => panic!("empty LoadingScreen must not complete Awake"),
        }

        // …then we inject real component instances (the host's job once the
        // scene graph resolves them) and prove Awake runs to completion and
        // drives the host effects (text clears, progress reset, userScreensPath).
        let tmp = rt.instantiate("TMPro.TextMeshProUGUI").unwrap().unwrap();
        let bar = rt.instantiate("KSP.UI.ProgressBar").unwrap().unwrap();
        for (field, val) in [
            ("tipsText", tmp.clone()),
            ("scrollBarText", tmp.clone()),
            ("scrollBarTextMasked", tmp.clone()),
        ] {
            // The TMP setters are internal MethodDefs; a non-null receiver is
            // enough for Awake's assignments to pass the null check.
            assert!(
                rt.set_field(&this, field, val).unwrap(),
                "field {field} must exist on LoadingScreen"
            );
        }
        assert!(rt.set_field(&this, "scrollBar", bar).unwrap());
        // Confirm the injections actually landed (non-null) before running.
        for field in [
            "tipsText",
            "scrollBar",
            "scrollBarText",
            "scrollBarTextMasked",
        ] {
            assert_eq!(
                rt.field_is_null(&this, field).unwrap(),
                Some(false),
                "field {field} should be non-null after injection"
            );
        }

        let outcome = run_and_explain(&mut rt, &this);
        let effects = rt.take_effects();
        match outcome {
            Ok(true) => {}
            Ok(false) => panic!("Awake should exist on LoadingScreen"),
            Err(e) => panic!(
                "injected Awake should complete, got: {e}\n  \
                 logs={:?}\n  text_sets={:?}\n  progress={:?}\n  unhandled={:?}",
                effects.logs, effects.text_sets, effects.progress_sets, effects.unhandled
            ),
        }
        // Awake sets userScreensPath via KSPUtil.ApplicationRootPath + Concat.
        assert!(
            !rt.field_is_null(&this, "userScreensPath").unwrap().unwrap(),
            "Awake should have populated userScreensPath"
        );
    }

    /// Diagnostic: trace TMPro.TextMeshProUGUI.OnEnable with tracing on.
    /// Run with `cargo test -p ksp_client dump_tmp_onenable -- --nocapture`.
    #[test]
    #[ignore = "external input: requires KSP_DIR and Assembly-CSharp.dll"]
    fn dump_tmp_onenable() {
        use super::runtime::ScriptRuntime;

        let managed = crate::ksp_install::managed_assembly()
            .expect("external KSP input unavailable: set KSP_DIR to the KSP export root");
        let app_root = crate::ksp_install::app_root()
            .expect("KSP application root must resolve when managed assembly is available");
        let mut rt = match ScriptRuntime::load(&managed, app_root) {
            Ok(rt) => rt,
            Err(e) => panic!("runtime load failed: {e}"),
        };
        let this = rt
            .instantiate("TMPro.TextMeshProUGUI")
            .unwrap()
            .expect("TMPro.TextMeshProUGUI not in assembly");

        rt.vm_proxy_set_trace(true);
        let r = rt.invoke_message("TMPro.TextMeshProUGUI", &this, "OnEnable");
        match r {
            Ok(_) => println!("TMP OnEnable completed"),
            Err(e) => {
                eprintln!("TMP OnEnable failed: {e}");
                rt.dump_trace_full();
            }
        }
    }

    /// Diagnostic: trace TMPro.TextMeshProUGUI.Awake and dump the last CIL
    /// instructions on failure, to pinpoint the `Ref + R4` struct issue.
    /// Run with `cargo test -p ksp_client dump_tmp_awake -- --nocapture`.
    #[test]
    #[ignore = "external input: requires KSP_DIR and Assembly-CSharp.dll"]
    fn dump_tmp_awake() {
        use super::runtime::ScriptRuntime;

        let managed = crate::ksp_install::managed_assembly()
            .expect("external KSP input unavailable: set KSP_DIR to the KSP export root");
        let app_root = crate::ksp_install::app_root()
            .expect("KSP application root must resolve when managed assembly is available");
        let mut rt = match ScriptRuntime::load(&managed, app_root) {
            Ok(rt) => rt,
            Err(e) => panic!("runtime load failed: {e}"),
        };
        let this = rt
            .instantiate("TMPro.TextMeshProUGUI")
            .unwrap()
            .expect("TMPro.TextMeshProUGUI not in assembly");

        rt.vm_proxy_set_trace(true);
        // Seed the serialized font size as Unity does (m_fontSize: 36).
        let _ = rt.set_field(&this, "m_fontSize", rustydotnet::values::Value::R4(36.0));
        // Resolve the failing getters so the trace names them instead of rids.
        for rid in [100690917u32, 100690922, 100690923] {
            println!(
                "method 0x{rid:08X} = {}",
                rt.method_name_by_rid(rid & 0x00FF_FFFF)
            );
        }
        for rid in [
            67130926u32,
            67130931,
            67130936,
            67130937,
            67131143,
            67131145,
            67131189,
        ] {
            println!(
                "field  0x{rid:08X} = {}",
                rt.field_info_by_rid(rid & 0x00FF_FFFF)
            );
        }
        // Read back what slots the object currently holds, to catch a
        // slot-mismatch between Stfld/Ldfld on m_fontSize.
        if let rustydotnet::values::Value::Ref(obj) = this {
            let before = rt.debug_field_dump(obj);
            eprintln!("fields BEFORE Awake: {before}");
        }
        let r = rt.invoke_message("TMPro.TextMeshProUGUI", &this, "Awake");
        match r {
            Ok(_) => println!("TMP Awake completed"),
            Err(e) => {
                eprintln!("TMP Awake failed: {e}");
                if let rustydotnet::values::Value::Ref(obj) = this {
                    eprintln!("fields AFTER Awake: {}", rt.debug_field_dump(obj));
                }
                rt.dump_trace_full();
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::<LoadEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let app_proxy = proxy.clone();
    let (loading_ready, loading_continue) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // Catch panics so a loader failure surfaces as LoadEvent::Failed
        // instead of leaving the loading screen spinning forever.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (|| -> Result<(), Box<dyn std::error::Error>> {
                let Some(root_path) = ksp_assets::install_root() else {
                    return Err("KSP install not found; set KSP_DIR".into());
                };
                let root = root_path.join("Assets");
                let root = root.as_path();
                let index = Arc::new(load_stage(&proxy, "GUID index", || GuidIndex::scan(root))?);
                let _ = proxy.send_event(LoadEvent::GuidIndex(Arc::clone(&index)));
                if let Some(file) = std::env::var_os("KSP_START_SCENE") {
                    let phase = Phase::from_file(&file.to_string_lossy())?;
                    let scene = LoadedScene::load(phase, &index, &proxy)?;
                    let _ = proxy.send_event(LoadEvent::Ready(phase, Box::new(scene)));
                    return Ok(());
                }
                let loading = LoadedScene::load(Phase::Loading, &index, &proxy)?;
                let _ = proxy.send_event(LoadEvent::Ready(Phase::Loading, Box::new(loading)));
                loading_continue
                    .recv()
                    .map_err(|_| "loading screen stopped before first frame")?;
                let _ = proxy.send_event(LoadEvent::Fraction("Loading".into(), 0.0));
                let _ = proxy.send_event(LoadEvent::Progress(
                    "Discovering PNG files for launcher cache".into(),
                ));
                let cache = std::env::temp_dir()
                    .join("kernel-space-program-cache")
                    .join("textures");
                let report = ksp_launcher::cache_pngs(root, &cache, |progress| {
                    let _ = proxy.send_event(LoadEvent::Fraction(
                        format!(
                            "Loading textures ({}/{})",
                            progress.completed, progress.total
                        ),
                        if progress.total == 0 {
                            1.0
                        } else {
                            progress.completed as f32 / progress.total as f32
                        },
                    ));
                    let _ = proxy.send_event(LoadEvent::Progress(format!(
                        "PNG cache {}/{}: {} ({})",
                        progress.completed,
                        progress.total,
                        progress.path.display(),
                        match progress.cache_hit {
                            Some(true) => "hit",
                            Some(false) => "decoded",
                            None => "error",
                        }
                    )));
                })?;
                for error in &report.errors {
                    let _ = proxy.send_event(LoadEvent::Progress(format!(
                        "Cache error {}: {}",
                        error.path.display(),
                        error.message
                    )));
                }
                if !report.errors.is_empty() {
                    return Err(format!("{} PNG cache errors", report.errors.len()).into());
                }
                drop(report);
                let menu = LoadedScene::load(Phase::MainMenu, &index, &proxy)?;
                let _ = proxy.send_event(LoadEvent::Ready(Phase::MainMenu, Box::new(menu)));
                Ok(())
            })()
        }));
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let _ = proxy.send_event(LoadEvent::Failed(error.to_string()));
            }
            Err(panic) => {
                let message = panic
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "loader thread panicked".to_string());
                let _ = proxy.send_event(LoadEvent::Failed(format!("panicked: {message}")));
            }
        }
    });
    // 7: no busy-loop. `about_to_wait` already calls `request_redraw()` every
    // pass, so the window keeps repainting while the loop stays in the default
    // `ControlFlow::Wait` — the CPU idles between frames instead of spinning.
    let mut app = App {
        trace_menu_hits: std::env::var_os("KSP_TRACE_MENU_HITS").is_some(),
        proxy: Some(app_proxy),
        loading_continue: Some(loading_ready),
        ..App::default()
    };
    event_loop.run_app(&mut app)?;
    if let Some(error) = app.failure {
        return Err(error.into());
    }
    Ok(())
}
