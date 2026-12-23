//! Runtime-facing adapter for the original KSP flight scene.
//!
//! This slice loads and retains the original scene's render assets and exposes
//! verified scene roles. It does not spawn a vessel, execute Unity behaviours,
//! process controls, or simulate flight.

use std::path::Path;

use ksp_assets::{SceneAssets, flight_scene::LoadedFlightScene};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlightRoute {
    Flight,
    MainMenu,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlightSceneRole {
    pub name: String,
    pub game_object_id: i64,
    pub active_in_hierarchy: bool,
}

pub struct FlightRuntime {
    loaded: LoadedFlightScene,
    roles: Vec<FlightSceneRole>,
    route: FlightRoute,
    elapsed: f64,
}

impl FlightRuntime {
    pub fn load(
        scene_path: impl AsRef<Path>,
        asset_root: impl AsRef<Path>,
    ) -> Result<Self, String> {
        let loaded = ksp_assets::flight_scene::load_flight_scene(scene_path, asset_root)?;
        let roles = loaded
            .assets
            .graph
            .nodes
            .iter()
            .filter(|node| FLIGHT_ROLE_NAMES.contains(&node.name.as_str()))
            .map(|node| FlightSceneRole {
                name: node.name.clone(),
                game_object_id: node.game_object_id,
                active_in_hierarchy: node.active_in_hierarchy,
            })
            .collect();
        Ok(Self {
            loaded,
            roles,
            route: FlightRoute::Flight,
            elapsed: 0.0,
        })
    }

    pub fn assets(&self) -> &SceneAssets {
        &self.loaded.assets
    }

    pub fn loaded(&self) -> &LoadedFlightScene {
        &self.loaded
    }

    pub fn roles(&self) -> &[FlightSceneRole] {
        &self.roles
    }

    pub fn role(&self, name: &str) -> Option<&FlightSceneRole> {
        self.roles.iter().find(|role| role.name == name)
    }

    /// Render preparation can consume the original scene graph and meshes.
    pub fn render_assets(&self) -> impl Iterator<Item = &SceneAssets> {
        std::iter::once(&self.loaded.assets)
    }

    /// Cameras eligible to render, preserving the original scene's depth order.
    pub fn render_cameras(&self) -> impl Iterator<Item = &ksp_assets::scene_graph::Camera> {
        eligible_render_cameras(&self.loaded.assets.cameras)
    }

    /// Final eligible camera by serialized depth, not necessarily the vessel camera.
    pub fn last_render_camera(&self) -> Option<&ksp_assets::scene_graph::Camera> {
        self.render_cameras().last()
    }

    /// Advance only the adapter's bounded scene clock; no physics is performed.
    pub fn update(&mut self, delta_time: f64) -> Result<FlightRoute, String> {
        validate_delta_time(delta_time)?;
        self.elapsed += delta_time.min(0.1);
        Ok(self.route)
    }

    pub fn elapsed(&self) -> f64 {
        self.elapsed
    }

    pub fn request_return_to_main_menu(&mut self) -> FlightRoute {
        self.route = FlightRoute::MainMenu;
        self.route
    }

    pub fn route(&self) -> FlightRoute {
        self.route
    }
}

fn main() {
    let (Some(scene_path), Some(asset_root)) = (
        std::env::var_os("KSP_FLIGHT_SCENE"),
        std::env::var_os("KSP_FLIGHT_ASSET_ROOT"),
    ) else {
        eprintln!("Set KSP_FLIGHT_SCENE and KSP_FLIGHT_ASSET_ROOT to original local KSP data");
        std::process::exit(2);
    };
    match FlightRuntime::load(scene_path, asset_root) {
        Ok(runtime) => println!(
            "Loaded original flight scene: {} scene nodes, {} cameras, {} mesh instances, {} verified roles; simulation and vessel spawning are unavailable",
            runtime.assets().graph.nodes.len(),
            runtime.assets().cameras.len(),
            runtime.assets().meshes.instances.len(),
            runtime.roles().len(),
        ),
        Err(error) => {
            eprintln!("Could not load original flight scene: {error}");
            std::process::exit(1);
        }
    }
}

fn eligible_render_cameras(
    cameras: &[ksp_assets::scene_graph::Camera],
) -> impl Iterator<Item = &ksp_assets::scene_graph::Camera> {
    cameras
        .iter()
        .filter(|camera| camera.enabled && camera.active_in_hierarchy)
}

fn validate_delta_time(delta_time: f64) -> Result<(), String> {
    if !delta_time.is_finite() || delta_time < 0.0 {
        Err(format!("invalid flight delta time {delta_time}"))
    } else {
        Ok(())
    }
}

const FLIGHT_ROLE_NAMES: [&str; 11] = [
    "FlightSimLogic",
    "GameLogic",
    "FlightUI",
    "ResourceDisplay",
    "InternalComponentManager",
    "IVASun",
    "internalSpace",
    "airspeedNoise",
    "FXCamera",
    "reentryGlowLight",
    "FXLogic",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_flight_scene_loads_through_asset_loaders_when_configured() {
        let (Some(scene_path), Some(asset_root)) = (
            std::env::var_os("KSP_FLIGHT_SCENE"),
            std::env::var_os("KSP_FLIGHT_ASSET_ROOT"),
        ) else {
            return;
        };
        let mut runtime = FlightRuntime::load(scene_path, asset_root).unwrap();
        for name in ["FlightSimLogic", "GameLogic", "FlightUI", "FXCamera"] {
            assert!(runtime.role(name).is_some(), "missing original role {name}");
        }
        assert!(!runtime.assets().graph.nodes.is_empty());
        assert!(!runtime.assets().cameras.is_empty());
        assert!(
            runtime
                .loaded()
                .input_handlers()
                .handlers
                .iter()
                .any(
                    |handler| handler.game_object.data["GameObject"]["m_Name"].as_str()
                        == Some("GameLogic")
                )
        );
        assert_eq!(runtime.render_assets().count(), 1);
        assert_eq!(runtime.route(), FlightRoute::Flight);
        assert_eq!(runtime.update(0.016).unwrap(), FlightRoute::Flight);
        assert!(runtime.elapsed() > 0.0);
        assert_eq!(runtime.request_return_to_main_menu(), FlightRoute::MainMenu);
    }

    #[test]
    fn render_camera_selection_ignores_disabled_and_inactive_cameras() {
        use ksp_assets::scene_graph::Camera;

        let camera = |component_id, depth, enabled, active_in_hierarchy| Camera {
            component_id,
            transform_id: component_id + 100,
            enabled,
            active_in_hierarchy,
            orthographic: false,
            orthographic_size: 1.0,
            field_of_view_degrees: 60.0,
            near: 0.1,
            far: 1000.0,
            depth,
            culling_mask: u32::MAX,
            clear_flags: 1,
            background_color: [0.0, 0.0, 0.0, 1.0],
            world_matrix: [[0.0; 4]; 4],
        };
        let cameras = [
            camera(1, -1.0, true, true),
            camera(2, 0.0, false, true),
            camera(3, 1.0, true, false),
            camera(4, 2.0, true, true),
        ];

        let eligible: Vec<_> = eligible_render_cameras(&cameras)
            .map(|camera| camera.component_id)
            .collect();
        assert_eq!(eligible, [1, 4]);
        assert_eq!(
            eligible_render_cameras(&cameras)
                .last()
                .unwrap()
                .component_id,
            4
        );
    }

    #[test]
    fn flight_runtime_rejects_invalid_delta_time() {
        for delta_time in [f64::NAN, f64::INFINITY, -0.01] {
            assert!(validate_delta_time(delta_time).is_err());
        }
        assert!(validate_delta_time(0.0).is_ok());
    }
}
