//! First-visit MainMenuEnvLogic behavior backed by recovered serialized references.
use ksp_assets::{
    scene_graph::{Camera, SceneGraph},
    unity::Scene,
};
use yaml_rust2::Yaml;

#[allow(dead_code)]
pub struct Menu {
    camera: i64,
    area: i64,
    position: [f64; 3],
    velocity: [f64; 3],
    target: [f64; 3],
    rotation: [f64; 4],
    target_rotation: [f64; 4],
    speed: f64,
    near_sq: f64,
    far_sq: f64,
    faded_objects: std::collections::HashSet<i64>,
    stage_targets: Vec<([f64; 3], [f64; 4])>,
}

fn local(pointer: &Yaml) -> Result<i64, String> {
    if pointer["m_FileID"].as_i64() != Some(0) {
        return Err("MainMenuEnvLogic: expected a scene-local reference".into());
    }
    pointer["m_PathID"]
        .as_i64()
        .ok_or_else(|| "MainMenuEnvLogic: missing reference path ID".into())
}

impl Menu {
    pub fn read(recovery: &Yaml, scene: &Scene, graph: &mut SceneGraph) -> Result<Self, String> {
        let entry = &recovery["mainMenuEnvLogic"];
        let data = &entry["data"];
        let id = entry["pathID"]
            .as_i64()
            .ok_or("MainMenuEnvLogic: missing component ID")?;
        let doc = scene
            .document(id)
            .filter(|doc| doc.class_id == 114 && !doc.stripped)
            .ok_or("MainMenuEnvLogic: component absent in scene")?;
        let live = &doc.data["MonoBehaviour"];
        let owner = local(&data["m_GameObject"])?;
        if entry["class"].as_str() != Some("MainMenuEnvLogic")
            || live["m_Script"]["guid"].as_str() != Some(super::MAIN_MENU_ENV_GUID)
            || live["m_GameObject"]["fileID"].as_i64() != Some(owner)
            || live["m_Enabled"].as_i64() != Some(1)
            || data["m_Enabled"].as_i64() != Some(1)
            || !graph
                .nodes
                .iter()
                .any(|n| n.game_object_id == owner && n.active_in_hierarchy)
        {
            return Err(
                "MainMenuEnvLogic: recovered component does not match active scene owner".into(),
            );
        }
        // MainMenuVisited and static CameraStage start false and zero respectively.
        let area = match local(&data["startingArea"])? {
            0 => local(&data["areas"][1])?,
            id => id,
        };
        let camera = local(&data["landscapeCamera"])?;
        if !graph
            .cameras(scene)?
            .iter()
            .any(|c| c.component_id == camera && c.enabled && c.active_in_hierarchy)
        {
            return Err(
                "MainMenuEnvLogic: landscape camera does not match an active scene camera".into(),
            );
        }
        let pose = |key: &str| -> Result<_, String> {
            let id = local(&data["camPivots"][0][key])?;
            let mut node = graph
                .nodes
                .iter()
                .find(|n| n.transform_id == id)
                .ok_or_else(|| format!("MainMenuEnvLogic: stage 0 {key} missing in graph"))?;
            let position = std::array::from_fn(|i| node.world_matrix[i][3]);
            let mut rotation = node.local_rotation;
            while let Some(parent) = node.parent {
                node = graph
                    .nodes
                    .iter()
                    .find(|n| n.transform_id == parent)
                    .ok_or("MainMenuEnvLogic: stage pivot parent missing")?;
                rotation = product(node.local_rotation, rotation);
            }
            Ok((position, normalize(rotation)))
        };
        let (position, rotation) = pose("initialPoint")?;
        let mut stage_targets = Vec::new();
        for pivot in super::tmp::array(data, "camPivots")? {
            let id = local(&pivot["targetPoint"])?;
            let mut node = graph
                .nodes
                .iter()
                .find(|n| n.transform_id == id)
                .ok_or("MainMenuEnvLogic: stage target missing in graph")?;
            let position = std::array::from_fn(|i| node.world_matrix[i][3]);
            let mut rotation = node.local_rotation;
            while let Some(parent) = node.parent {
                node = graph
                    .nodes
                    .iter()
                    .find(|n| n.transform_id == parent)
                    .ok_or("MainMenuEnvLogic: stage target parent missing")?;
                rotation = product(node.local_rotation, rotation);
            }
            stage_targets.push((position, normalize(rotation)));
        }
        let (target, target_rotation) = pose("targetPoint")?;
        let speed = super::tmp::scalar(data, "cameraChaseSpeed")?;
        let near = super::tmp::scalar(data, "fadeStartDistance")?;
        let far = super::tmp::scalar(data, "fadeEndDistance")?;
        if speed <= 0.0 || near < 0.0 || far <= near {
            return Err("MainMenuEnvLogic: invalid chase speed or fade range".into());
        }
        let mut faded_objects = std::collections::HashSet::new();
        for (field, class, type_name) in [
            ("uiRenderers", 23, "MeshRenderer"),
            ("uiTexts", 114, "MonoBehaviour"),
        ] {
            for ptr in super::tmp::array(data, field)? {
                let id = local(ptr)?;
                let object = scene
                    .document(id)
                    .filter(|doc| doc.class_id == class)
                    .and_then(|doc| doc.data[type_name]["m_GameObject"]["fileID"].as_i64())
                    .ok_or_else(|| format!("MainMenuEnvLogic: invalid {field} component {id}"))?;
                faded_objects.insert(object);
            }
        }
        graph.set_active(area, true)?;
        Ok(Self {
            camera,
            area,
            position,
            velocity: [0.0; 3],
            target,
            rotation,
            target_rotation,
            speed,
            stage_targets,
            near_sq: near * near,
            far_sq: far * far,
            faded_objects,
        })
    }

    #[allow(dead_code)]
    pub fn description(&self) -> String {
        format!(
            "MainMenuEnvLogic: first visit, stage 0, starting area {}, landscape camera {}; revisits and stage changes are not yet wired",
            self.area, self.camera
        )
    }

    #[allow(dead_code)]
    pub fn advance(&mut self, dt: f64, cameras: &mut [Camera]) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, self.speed * 10.0)
        } else {
            0.0
        };
        // Unity's SmoothDamp (unlimited max speed) and Quaternion.Lerp.
        let omega = 2.0 / self.speed;
        let x = omega * dt;
        let decay = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
        for axis in 0..3 {
            let change = self.position[axis] - self.target[axis];
            let temp = (self.velocity[axis] + omega * change) * dt;
            self.velocity[axis] = (self.velocity[axis] - omega * temp) * decay;
            self.position[axis] = self.target[axis] + (change + temp) * decay;
        }
        let t = (self.speed * dt).clamp(0.0, 1.0);
        let sign = if self
            .rotation
            .iter()
            .zip(self.target_rotation)
            .map(|(a, b)| a * b)
            .sum::<f64>()
            < 0.0
        {
            -1.0
        } else {
            1.0
        };
        self.rotation = normalize(std::array::from_fn(|i| {
            (1.0 - t) * self.rotation[i] + t * sign * self.target_rotation[i]
        }));
        if let Some(camera) = cameras.iter_mut().find(|c| c.component_id == self.camera) {
            camera.world_matrix =
                ksp_assets::scene_graph::matrix(self.position, self.rotation, [1.0; 3]);
        }
    }

    pub fn camera_id(&self) -> i64 {
        self.camera
    }

    pub fn go_to_stage(&mut self, stage: usize) {
        if let Some((target, rotation)) = self.stage_targets.get(stage).copied() {
            self.target = target;
            self.target_rotation = rotation;
            self.velocity = [0.0; 3];
        }
    }

    #[allow(dead_code)]
    pub fn fade(&self, owner: i64, world: [[f64; 4]; 4]) -> f32 {
        if !self.faded_objects.contains(&owner) {
            return 1.0;
        }
        let distance_sq: f64 = (0..3)
            .map(|i| (world[i][3] - self.position[i]).powi(2))
            .sum();
        ((self.far_sq - distance_sq) / (self.far_sq - self.near_sq)).clamp(0.0, 1.0) as f32
    }
}

pub(crate) fn product([x, y, z, w]: [f64; 4], [a, b, c, d]: [f64; 4]) -> [f64; 4] {
    [
        w * a + x * d + y * c - z * b,
        w * b - x * c + y * d + z * a,
        w * c + x * b - y * a + z * d,
        w * d - x * a - y * b - z * c,
    ]
}

pub(crate) fn normalize(q: [f64; 4]) -> [f64; 4] {
    let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    q.map(|v| v / norm)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_menu() -> Menu {
        Menu {
            camera: 1,
            area: 2,
            position: [0.0; 3],
            velocity: [0.0; 3],
            target: [10.0, -4.0, 2.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            target_rotation: [0.0, 0.0, 0.0, 1.0],
            speed: 0.6,
            near_sq: 1.0,
            far_sq: 4.0,
            faded_objects: Default::default(),
            stage_targets: Vec::new(),
        }
    }

    #[test]
    fn huge_elapsed_time_is_capped_before_smooth_damp_overflows() {
        let mut huge_dt = test_menu();
        let mut capped_dt = test_menu();
        let huge_dt_seconds = f64::MAX;
        let mut huge_dt_cameras = vec![Camera {
            component_id: 1,
            transform_id: 2,
            enabled: true,
            active_in_hierarchy: true,
            orthographic: false,
            orthographic_size: 5.0,
            field_of_view_degrees: 60.0,
            near: 0.1,
            far: 1000.0,
            depth: 0.0,
            culling_mask: u32::MAX,
            clear_flags: 1,
            background_color: [0.0; 4],
            world_matrix: ksp_assets::scene_graph::matrix(
                huge_dt.position,
                huge_dt.rotation,
                [1.0; 3],
            ),
        }];
        let mut capped_dt_cameras = huge_dt_cameras.clone();

        huge_dt.advance(huge_dt_seconds, &mut huge_dt_cameras);
        capped_dt.advance(capped_dt.speed * 10.0, &mut capped_dt_cameras);

        assert_eq!(huge_dt.position, capped_dt.position);
        assert_eq!(huge_dt.velocity, capped_dt.velocity);
        assert!(huge_dt.position.iter().all(|value| value.is_finite()));
        assert!(
            huge_dt_cameras[0]
                .world_matrix
                .iter()
                .flatten()
                .all(|value| value.is_finite())
        );
    }

    #[test]
    fn original_scene_camera_chase_uses_elapsed_time_after_a_slow_frame() {
        let Some(root) = ksp_assets::install_root() else {
            return;
        };
        let scene_path = root.join("Assets/_Scenes/kspMainMenu.unity");
        let Ok(scene_text) = std::fs::read_to_string(scene_path) else {
            return;
        };
        let recovery_path = ksp_assets::recovered_menu_data();
        let Some(recovery_path) = recovery_path else {
            return;
        };
        let recovery = crate::tmp::read(&recovery_path).unwrap();
        let scene = Scene::from_documents(ksp_assets::unity::parse(&scene_text).unwrap()).unwrap();
        let mut graph = SceneGraph::from_scene(&scene).unwrap();
        let mut menu = Menu::read(&recovery, &scene, &mut graph).unwrap();
        let initial = menu.position;
        let mut cameras = graph.cameras(&scene).unwrap();

        menu.advance(0.1, &mut cameras);

        let moved = (0..3)
            .map(|axis| (menu.position[axis] - initial[axis]).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!(moved > 0.0);
        assert!((menu.speed - 0.6).abs() < 1e-5);
        let mut capped = Menu {
            position: initial,
            velocity: [0.0; 3],
            ..menu
        };
        capped.advance(0.04, &mut cameras);
        let capped_moved = (0..3)
            .map(|axis| (capped.position[axis] - initial[axis]).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!(moved > capped_moved);
    }
}
