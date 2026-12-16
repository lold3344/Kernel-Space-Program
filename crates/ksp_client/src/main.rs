mod camera;
mod canvas;
mod prepare;
mod runtime;
mod scene_bind;
mod unity_host;

use std::{path::Path, sync::Arc, time::Instant};

use ksp_assets::{
    SceneAssets,
    guid::GuidIndex,
    scene_graph::{Camera, SceneGraph},
    scene_meshes::SceneMeshes,
    unity::Scene,
};
use ksp_launcher::scene_cache::{CacheStatus, SceneCache};
use ksp_render::{
    overlay::{OverlayImage, OverlayRect},
    window::{CameraDraws, Draw, FrameStatus, SceneHandle, WindowDevice},
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

const ROTATO_GUID: &str = "467fc36737e08a564fe92596e3cda79b";
const MAIN_MENU_ENV_GUID: &str = "d981c5578599edd6e4c118844d28a503";
const FIXED_STEP: f64 = 0.02;
const WINDOW_TITLE: &str = "Kernel Space Program";

struct Animation {
    graph: SceneGraph,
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
        Ok(Self {
            graph,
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

struct LoadedScene {
    animation: Option<Box<Animation>>,
    meshes: SceneMeshes,
    cameras: Vec<Camera>,
    draws: Vec<prepare::PreparedDraw>,
    canvas: canvas::Canvas,
}

enum LoadEvent {
    Progress(String),
    Ready(Phase, Box<LoadedScene>),
    Failed(String),
}

#[derive(Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Loading,
    MainMenu,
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
        diagnostics.push(format!("MainMenuEnvLogic {}: camera stage, movement and UI fading are unsupported; serialized camera state retained", doc.file_id));
        if data["camPivots"].is_badvalue() || data["landscapeCamera"].is_badvalue() {
            diagnostics.push(format!(
                "MainMenuEnvLogic {}: camPivots or landscapeCamera not serialized",
                doc.file_id
            ));
        }
        if random_enabled {
            diagnostics.push(format!("MainMenuEnvLogic {}: menu-visited state and random startup selection are unsupported", doc.file_id));
        }
    }
    diagnostics
}

impl LoadedScene {
    fn load(
        root: &Path,
        name: &str,
        index: &GuidIndex,
        proxy: &EventLoopProxy<LoadEvent>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let cache = SceneCache::new(
            std::env::temp_dir()
                .join("kernel-space-program-cache")
                .join("scenes"),
        );
        let cached = load_stage(proxy, &format!("{name} source document cache"), || {
            cache.load_file(&root.join("_Scenes").join(name))
        })
        .map_err(|error| format!("{name}: {error}"))?;
        let status = match &cached.status {
            CacheStatus::Hit => "hit".to_owned(),
            CacheStatus::Miss => "miss; parsed and stored".to_owned(),
            CacheStatus::Rebuilt(reason) => format!("rebuilt after error: {reason}"),
            CacheStatus::NotStored(reason) => format!("parsed but not stored: {reason}"),
        };
        let _ = proxy.send_event(LoadEvent::Progress(format!(
            "{name} source document cache: {status}"
        )));
        let assets = load_stage(proxy, &format!("{name} scene collection"), || {
            SceneAssets::collect(&cached.scene, index, |scene, graph| {
                for diagnostic in select_menu_environment(scene, graph) {
                    let _ = proxy.send_event(LoadEvent::Progress(diagnostic));
                }
            })
        })?;
        let canvas = canvas::Canvas::collect(&assets, index);
        let SceneAssets {
            documents: scene,
            graph,
            cameras,
            meshes,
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
        let draws = load_stage(proxy, &format!("{name} draw preparation"), || {
            Ok::<_, std::convert::Infallible>(prepare::prepare(&meshes))
        })?;
        let animation = if scene.documents().iter().any(|doc| {
            doc.class_id == 114
                && doc.data["MonoBehaviour"]["m_Script"]["guid"].as_str() == Some(ROTATO_GUID)
        }) {
            Some(Box::new(Animation::new(&scene, graph)?))
        } else {
            None
        };
        Ok(Self {
            animation,
            meshes,
            cameras,
            draws,
            canvas,
        })
    }
}

struct RenderObject {
    node_index: Option<usize>,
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
    phase: Phase,
    scene_presented: bool,
    pending: std::collections::VecDeque<(Phase, LoadedScene)>,
    upload: Option<(Phase, LoadedScene, usize)>,
    next_objects: Vec<RenderObject>,
    ui_textures: UiTextures,
    images: Vec<OverlayImage>,
    hits: Vec<(OverlayRect, usize)>,
    pointer: Option<[f32; 2]>,
    pressed: Option<usize>,
}

impl App {
    fn hit(&self) -> Option<usize> {
        let point = self.pointer?;
        self.hits
            .iter()
            .rev()
            .find(|(rect, _)| canvas::contains(*rect, point))
            .map(|(_, index)| *index)
    }
}

fn build_ui(
    scene: &LoadedScene,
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
        let bounds = element.rect(w, h);
        match &element.graphic {
            Graphic::Image(i) => {
                if let Some(&texture) = textures.canvas.get(*i) {
                    images.push(OverlayImage {
                        texture,
                        rect: bounds,
                        uv: [0., 0., 1., 1.],
                    });
                }
            }
            Graphic::Text(text, size, i) => {
                if let (Some(font), Some(&texture)) =
                    (scene.canvas.fonts.get(*i), textures.fonts.get(*i))
                {
                    font.text(
                        images,
                        texture,
                        OverlayRect {
                            height: bounds.height.min(*size),
                            ..bounds
                        },
                        text,
                    );
                }
            }
            Graphic::Button { .. } => hits.push((bounds, index)),
        }
    }
}

#[derive(Default)]
struct UiTextures {
    canvas: Vec<SceneHandle>,
    fonts: Vec<SceneHandle>,
}

impl UiTextures {
    fn upload(
        renderer: &mut WindowDevice,
        scene: &LoadedScene,
    ) -> Result<Self, ksp_render::window::WindowError> {
        Ok(Self {
            fonts: scene
                .canvas
                .fonts
                .iter()
                .map(|font| canvas::upload(renderer, &font.pixels))
                .collect::<Result<_, _>>()?,
            canvas: scene
                .canvas
                .textures
                .iter()
                .map(|texture| canvas::upload(renderer, texture))
                .collect::<Result<_, _>>()?,
        })
    }
}

impl App {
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
        let window =
            match event_loop.create_window(Window::default_attributes().with_title(WINDOW_TITLE)) {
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
            LoadEvent::Progress(message) => eprintln!("{message}"),
            LoadEvent::Ready(phase, scene) => self.pending.push_back((phase, *scene)),
            LoadEvent::Failed(error) => {
                self.fail(event_loop, format!("Loading failed: {error}"));
            }
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some((phase, scene, _)) = self.upload.take() {
            self.pending.push_front((phase, scene));
        } else if let Some(mut scene) = self.scene.take() {
            if let Some(animation) = &mut scene.animation {
                animation.last = None;
            }
            let phase = std::mem::take(&mut self.phase);
            self.pending.push_front((phase, scene));
        }
        self.objects.clear();
        self.renderer = None;
        self.window = None;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window.as_ref().map(|window| window.id()) != Some(id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = Some([position.x as f32, position.y as f32])
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                self.pointer = None;
                self.pressed = None;
            }
            WindowEvent::MouseInput {
                state,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                let hit = self.hit();
                if state.is_pressed() {
                    self.pressed = hit;
                } else if let Some(index) = self.pressed.take()
                    && hit == Some(index)
                    && let Some(scene) = &self.scene
                    && let Some(element) = scene.canvas.elements.get(index)
                    && let canvas::Graphic::Button { target, method } = &element.graphic
                {
                    eprintln!(
                        "Canvas Button {} clicked: unsupported callback (target={target:?}, method={method:?})",
                        element.id
                    );
                }
            }
            WindowEvent::Resized(_) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize();
                }
            }
            WindowEvent::RedrawRequested => {
                if let (Some(renderer), Some(scene), Some(window)) =
                    (&mut self.renderer, &mut self.scene, &self.window)
                {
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
                            if let Some(node) = animation
                                .graph
                                .nodes
                                .iter()
                                .find(|node| node.transform_id == camera.transform_id)
                            {
                                camera.world_matrix = node.world_matrix;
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
                            self.order.clear();
                            self.order.extend(0..self.objects.len());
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
                            for &index in &self.order {
                                let object = &self.objects[index];
                                if camera.culling_mask & (1_u32 << object.layer) != 0
                                    && let Some(mvp) = camera::model_view_projection(
                                        camera,
                                        object.world_matrix,
                                        aspect,
                                    )
                                {
                                    let draw = Draw {
                                        scene: object.handle,
                                        mvp,
                                    };
                                    if object.transparent {
                                        self.transparent[count].push(draw);
                                    } else {
                                        self.opaque[count].push(draw);
                                    }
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
                        [size.width as f32, size.height as f32],
                        &self.ui_textures,
                        &mut self.images,
                        &mut self.hits,
                    );
                    match renderer.present_cameras_with_ui(
                        [0.0, 0.0, 0.0, 1.0],
                        &cameras[..count],
                        &[],
                        &self.images,
                    ) {
                        Ok(FrameStatus::Presented) if !self.scene_presented => {
                            self.scene_presented = true;
                            eprintln!(
                                "First frame: {:?}; {count} cameras, {} UI quads",
                                self.phase,
                                self.images.len()
                            );
                        }
                        Ok(_) => {}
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
            && self.upload.is_none()
            && let Some((phase, scene)) = self.pending.pop_front()
        {
            self.next_objects.clear();
            self.upload = Some((phase, scene, 0));
        }
        if let (Some(renderer), Some((_, scene, index))) = (&mut self.renderer, &mut self.upload) {
            if let Some(draw) = scene.draws.get(*index) {
                let texture = &scene.meshes.textures[draw.texture_index];
                match renderer.load_scene(
                    &draw.vertices,
                    &draw.indices,
                    texture.width,
                    texture.height,
                    &texture.rgba,
                ) {
                    Ok(handle) => self.next_objects.push(RenderObject {
                        node_index: scene.animation.as_ref().and_then(|animation| {
                            animation
                                .graph
                                .nodes
                                .iter()
                                .position(|node| node.game_object_id == draw.game_object_id)
                        }),
                        handle,
                        world_matrix: draw.world_matrix,
                        layer: draw.layer,
                        transparent: draw.transparent,
                    }),
                    Err(error) => {
                        self.fail(event_loop, format!("GPU upload failed: {error}"));
                        return;
                    }
                }
                *index += 1;
                eprintln!("GPU upload: {}/{}", *index, scene.draws.len());
            } else if self.scene.is_none() || self.scene_presented {
                let (phase, scene, _) = self.upload.take().unwrap();
                match UiTextures::upload(renderer, &scene) {
                    Ok(textures) => self.ui_textures = textures,
                    Err(error) => {
                        self.fail(event_loop, format!("UI upload failed: {error}"));
                        return;
                    }
                }
                std::mem::swap(&mut self.objects, &mut self.next_objects);
                let mut images = 0;
                let mut buttons = 0;
                for element in &scene.canvas.elements {
                    match &element.graphic {
                        canvas::Graphic::Image(_) => images += 1,
                        canvas::Graphic::Text(text, ..) => images += text.chars().count(),
                        canvas::Graphic::Button { .. } => buttons += 1,
                    }
                }
                self.images = Vec::with_capacity(images);
                self.hits = Vec::with_capacity(buttons);
                self.pressed = None;
                eprintln!(
                    "Active scene: {:?}; {} Canvas elements, {} fonts",
                    phase,
                    scene.canvas.elements.len(),
                    scene.canvas.fonts.len()
                );
                self.opaque = (0..scene.cameras.len())
                    .map(|_| Vec::with_capacity(self.objects.len()))
                    .collect();
                self.transparent = (0..scene.cameras.len())
                    .map(|_| Vec::with_capacity(self.objects.len()))
                    .collect();
                self.order = Vec::with_capacity(self.objects.len());
                self.phase = phase;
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
    use super::{select_menu_environment, stage};
    use ksp_assets::{
        scene_graph::SceneGraph,
        unity::{self, Scene},
    };
    use rustydotnet::values::Value;
    #[allow(unused_imports)]
    use super::runtime::ScriptRuntime;

    #[test]
    fn window_title_remains_unchanged() {
        assert_eq!(super::WINDOW_TITLE, "Kernel Space Program");
    }

    #[test]
    fn original_rotato_fixed_step_and_hierarchy() {
        let path = "C:/MGames/In Development/Kerbal Space Program/Assets/_Scenes/kspMainMenu.unity";
        let Ok(input) = std::fs::read_to_string(path) else {
            return;
        };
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
    fn stripped_bindings_recover_the_unique_animated_environment() {
        let path = "C:/MGames/In Development/Kerbal Space Program/Assets/_Scenes/kspMainMenu.unity";
        let Ok(input) = std::fs::read_to_string(path) else {
            return;
        };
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
        let script = scene.document(2349).unwrap();
        assert!(script.data["MonoBehaviour"]["camPivots"].is_badvalue());
        assert!(script.data["MonoBehaviour"]["landscapeCamera"].is_badvalue());
    }

    #[test]
    fn serialized_starting_area_is_used_without_name_matching() {
        let path = "C:/MGames/In Development/Kerbal Space Program/Assets/_Scenes/kspMainMenu.unity";
        let Ok(input) = std::fs::read_to_string(path) else {
            return;
        };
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
    fn dump_loading_screen_awake() {
        use rustydotnet::assembly::Assembly;
        use rustydotnet::il::{MethodBody, Operand};
        use rustydotnet::md_tables::{token_rid, token_table, TableId};

        let dll = "C:/Steam/steamapps/common/Kerbal Space Program/KSP_x64_Data/Managed/Assembly-CSharp.dll";
        let Ok(data) = std::fs::read(dll) else { return };
        let asm = Assembly::load_bytes(data, dll).unwrap();
        let td = asm.find_typedef_by_fullname("LoadingScreen").unwrap();
        let target = std::env::var("DUMP_METHOD").unwrap_or_else(|_| "Awake".into());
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
            println!("IL_{:04X}: {:?} {:?}{}", ins.offset, ins.op, ins.operand, extra);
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
    /// through the Unity host hook. Skips silently when the KSP install or the
    /// DLL is unavailable on this machine. This test is the canary for which
    /// host icalls `Awake` still needs — run it and read `unhandled`.
    #[test]
    fn loading_screen_awake_runs_through_interpreter() {
        use super::runtime::ScriptRuntime;
        use std::path::PathBuf;

        let managed = PathBuf::from(
            "C:/Steam/steamapps/common/Kerbal Space Program/KSP_x64_Data/Managed/Assembly-CSharp.dll",
        );
        if !managed.is_file() {
            return;
        }
        let app_root = "C:/Steam/steamapps/common/Kerbal Space Program".to_string();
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
        for field in ["tipsText", "scrollBar", "scrollBarText", "scrollBarTextMasked"] {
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
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::<LoadEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let root = Path::new("C:/MGames/In Development/Kerbal Space Program/Assets");
            let index = load_stage(&proxy, "GUID index", || GuidIndex::scan(root))?;
            let loading = LoadedScene::load(root, "ksploading.unity", &index, &proxy)?;
            let _ = proxy.send_event(LoadEvent::Ready(Phase::Loading, Box::new(loading)));
            let _ = proxy.send_event(LoadEvent::Progress(
                "Discovering PNG files for launcher cache".into(),
            ));
            let cache = std::env::temp_dir()
                .join("kernel-space-program-cache")
                .join("textures");
            let report = ksp_launcher::cache_pngs(root, &cache, |progress| {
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
            let menu = LoadedScene::load(root, "kspMainMenu.unity", &index, &proxy)?;
            let _ = proxy.send_event(LoadEvent::Ready(Phase::MainMenu, Box::new(menu)));
            Ok(())
        })();
        if let Err(error) = result {
            let _ = proxy.send_event(LoadEvent::Failed(error.to_string()));
        }
    });
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App::default();
    event_loop.run_app(&mut app)?;
    if let Some(error) = app.failure {
        return Err(error.into());
    }
    Ok(())
}
