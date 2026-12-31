//! Runtime transition behavior for KSP's original `loadingBuffer` scene.
//!
//! This scene is transition data, not a loading-screen presentation. Its
//! serialized assets are retained and summarized, while the runtime API emits
//! explicit host commands instead of claiming that the scene was rendered.

use std::path::Path;

use ksp_assets::{SceneAssets, guid::GuidIndex, unity::Scene};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioListenerData {
    pub component_id: i64,
    pub game_object_id: i64,
    pub active_in_hierarchy: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderImplications {
    /// Active and enabled renderers represented in the serialized scene graph.
    pub active_enabled_renderer_count: usize,
    /// Active cameras available to render the transition scene.
    pub active_camera_count: usize,
    /// The scene has collected uGUI graphics in the runtime canvas model.
    pub has_canvas_graphics: bool,
}

impl RenderImplications {
    /// Whether the current scene renderer has enough serialized content to
    /// present this scene on its own. This does not guarantee visual fidelity.
    pub fn can_present_scene(&self) -> bool {
        self.active_camera_count > 0
            && (self.active_enabled_renderer_count > 0 || self.has_canvas_graphics)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioImplications {
    /// Unity AudioListener components found in the expanded scene.
    pub listeners: Vec<AudioListenerData>,
    /// Whether a runtime audio output/listener path is required for this scene.
    pub requires_audio_listener: bool,
}

pub struct LoadingBuffer {
    /// Expanded original scene, hierarchy, cameras, meshes, and UI data.
    pub assets: SceneAssets,
    pub render: RenderImplications,
    pub audio: AudioImplications,
}

/// Loads `loadingBuffer.unity` and its referenced assets through the shared loaders.
pub fn load_loading_buffer(
    scene_path: impl AsRef<Path>,
    asset_root: impl AsRef<Path>,
) -> Result<LoadingBuffer, String> {
    let scene_path = scene_path.as_ref();
    let asset_root = asset_root.as_ref();
    let text = std::fs::read_to_string(scene_path)
        .map_err(|error| format!("{}: {error}", scene_path.display()))?;
    let scene = Scene::from_documents(
        ksp_assets::unity::parse_as(&text, "loadingBuffer.unity")
            .map_err(|error| format!("{}: {error}", scene_path.display()))?,
    )?;
    let index = GuidIndex::scan(asset_root)
        .map_err(|error| format!("{}: {error}", asset_root.display()))?;
    let assets = SceneAssets::try_collect(&scene, &index, |_, _| Ok(()))
        .map_err(|error| format!("loadingBuffer asset loading failed: {error}"))?;

    let active_enabled_renderer_count = assets
        .graph
        .nodes
        .iter()
        .filter(|node| node.active_in_hierarchy)
        .flat_map(|node| &node.renderers)
        .filter(|renderer| renderer.enabled)
        .count();
    let listeners = assets
        .documents
        .documents()
        .iter()
        .filter(|document| document.class_id == 81)
        .filter_map(|document| {
            let game_object_id =
                document.data["AudioListener"]["m_GameObject"]["fileID"].as_i64()?;
            let node = assets
                .graph
                .nodes
                .iter()
                .find(|node| node.game_object_id == game_object_id)?;
            Some(AudioListenerData {
                component_id: document.file_id,
                game_object_id,
                active_in_hierarchy: node.active_in_hierarchy,
                enabled: document.data["AudioListener"]["m_Enabled"].as_i64() != Some(0),
            })
        })
        .collect::<Vec<_>>();
    let active_camera_count = assets
        .cameras
        .iter()
        .filter(|camera| camera.enabled && camera.active_in_hierarchy)
        .count();
    let has_canvas_graphics = assets.ui.components.iter().any(|component| {
        matches!(
            &component.kind,
            ksp_assets::ui::ComponentKind::Image
                | ksp_assets::ui::ComponentKind::RawImage
                | ksp_assets::ui::ComponentKind::Text
        )
    });
    let requires_audio_listener = listeners
        .iter()
        .any(|listener| listener.active_in_hierarchy && listener.enabled);

    Ok(LoadingBuffer {
        assets,
        render: RenderImplications {
            active_enabled_renderer_count,
            active_camera_count,
            has_canvas_graphics,
        },
        audio: AudioImplications {
            listeners,
            requires_audio_listener,
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionPhase {
    Ready,
    WaitingForDestination,
    HandedOff,
}

/// What the host should do with presentation while the destination loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionPresentation {
    /// `loadingBuffer` has no usable camera plus drawable content. Keep the
    /// host's current presentation; do not treat this scene as rendered.
    KeepHostPresentation,
    /// Serialized camera and drawable content exist; the host may render it.
    SceneCanBePresented,
}

/// Explicit work for the client/render/audio host. Commands do not perform
/// rendering or audio output themselves.
#[derive(Debug, Clone, PartialEq)]
pub enum TransitionCommand {
    Begin {
        presentation: TransitionPresentation,
        enable_audio_listener_components: Vec<i64>,
    },
    Wait {
        elapsed_seconds: f64,
    },
    HandoffToDestination,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionError {
    AlreadyStarted,
    NotStarted,
    InvalidDeltaTime,
    ElapsedTimeOverflow,
}

/// Callable transition state machine built from a successfully loaded original
/// `LoadingBuffer`. The host starts it, ticks while preparing a destination,
/// then consumes the handoff command to activate that destination.
#[derive(Debug, Clone)]
pub struct LoadingBufferRuntime {
    presentation: TransitionPresentation,
    audio_listener_components: Vec<i64>,
    phase: TransitionPhase,
    elapsed_seconds: f64,
}

impl LoadingBufferRuntime {
    pub fn from_loaded(loaded: &LoadingBuffer) -> Self {
        Self::from_implications(&loaded.render, &loaded.audio)
    }

    fn from_implications(render: &RenderImplications, audio: &AudioImplications) -> Self {
        Self {
            presentation: if render.can_present_scene() {
                TransitionPresentation::SceneCanBePresented
            } else {
                TransitionPresentation::KeepHostPresentation
            },
            audio_listener_components: audio
                .listeners
                .iter()
                .filter(|listener| listener.active_in_hierarchy && listener.enabled)
                .map(|listener| listener.component_id)
                .collect(),
            phase: TransitionPhase::Ready,
            elapsed_seconds: 0.0,
        }
    }

    pub fn phase(&self) -> TransitionPhase {
        self.phase
    }

    pub fn elapsed_seconds(&self) -> f64 {
        self.elapsed_seconds
    }

    /// Begin transition coordination and return host work derived from the
    /// original scene's camera, drawable, and audio-listener data.
    pub fn begin(&mut self) -> Result<TransitionCommand, TransitionError> {
        if self.phase != TransitionPhase::Ready {
            return Err(TransitionError::AlreadyStarted);
        }
        self.phase = TransitionPhase::WaitingForDestination;
        Ok(TransitionCommand::Begin {
            presentation: self.presentation,
            enable_audio_listener_components: self.audio_listener_components.clone(),
        })
    }

    /// Advance the transition. A ready destination is handed off immediately;
    /// otherwise elapsed time is accumulated and the host retains presentation.
    pub fn tick(
        &mut self,
        delta_seconds: f64,
        destination_ready: bool,
    ) -> Result<TransitionCommand, TransitionError> {
        if self.phase == TransitionPhase::Ready {
            return Err(TransitionError::NotStarted);
        }
        if self.phase == TransitionPhase::HandedOff {
            return Err(TransitionError::AlreadyStarted);
        }
        if !delta_seconds.is_finite() || delta_seconds < 0.0 {
            return Err(TransitionError::InvalidDeltaTime);
        }
        let elapsed_seconds = self.elapsed_seconds + delta_seconds;
        if !elapsed_seconds.is_finite() {
            return Err(TransitionError::ElapsedTimeOverflow);
        }
        self.elapsed_seconds = elapsed_seconds;
        if destination_ready {
            self.phase = TransitionPhase::HandedOff;
            Ok(TransitionCommand::HandoffToDestination)
        } else {
            Ok(TransitionCommand::Wait {
                elapsed_seconds: self.elapsed_seconds,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(
        active_camera_count: usize,
        active_enabled_renderer_count: usize,
        has_canvas_graphics: bool,
        listeners: Vec<AudioListenerData>,
    ) -> LoadingBufferRuntime {
        LoadingBufferRuntime::from_implications(
            &RenderImplications {
                active_enabled_renderer_count,
                active_camera_count,
                has_canvas_graphics,
            },
            &AudioImplications {
                requires_audio_listener: listeners
                    .iter()
                    .any(|listener| listener.active_in_hierarchy && listener.enabled),
                listeners,
            },
        )
    }

    #[test]
    fn transition_waits_then_hands_off_once() {
        let mut transition = runtime(1, 2, false, vec![]);
        assert_eq!(
            transition.begin().unwrap(),
            TransitionCommand::Begin {
                presentation: TransitionPresentation::SceneCanBePresented,
                enable_audio_listener_components: vec![],
            }
        );
        assert_eq!(transition.phase(), TransitionPhase::WaitingForDestination);
        assert_eq!(
            transition.tick(0.25, false).unwrap(),
            TransitionCommand::Wait {
                elapsed_seconds: 0.25
            }
        );
        assert_eq!(
            transition.tick(0.5, true).unwrap(),
            TransitionCommand::HandoffToDestination
        );
        assert_eq!(transition.phase(), TransitionPhase::HandedOff);
        assert_eq!(transition.elapsed_seconds(), 0.75);
        assert_eq!(
            transition.tick(0.0, true),
            Err(TransitionError::AlreadyStarted)
        );
    }

    #[test]
    fn transition_waits_through_a_bounded_long_destination_load() {
        let mut transition = runtime(1, 1, false, vec![]);
        transition.begin().unwrap();
        let delta = 1.0 / 60.0;
        let steps = 10_000;
        for step in 1..=steps {
            assert!(matches!(
                transition.tick(delta, false).unwrap(),
                TransitionCommand::Wait { elapsed_seconds }
                    if elapsed_seconds == transition.elapsed_seconds()
                        && (elapsed_seconds - delta * step as f64).abs() < 1e-9
            ));
            assert_eq!(transition.phase(), TransitionPhase::WaitingForDestination);
        }
        assert_eq!(
            transition.tick(delta, true).unwrap(),
            TransitionCommand::HandoffToDestination
        );
        assert_eq!(transition.phase(), TransitionPhase::HandedOff);
    }

    #[test]
    fn transition_preserves_host_presentation_when_scene_has_no_render_path() {
        let listeners = vec![
            AudioListenerData {
                component_id: 41,
                game_object_id: 9,
                active_in_hierarchy: true,
                enabled: true,
            },
            AudioListenerData {
                component_id: 42,
                game_object_id: 10,
                active_in_hierarchy: false,
                enabled: true,
            },
        ];
        let mut transition = runtime(0, 0, false, listeners);
        assert_eq!(
            transition.begin().unwrap(),
            TransitionCommand::Begin {
                presentation: TransitionPresentation::KeepHostPresentation,
                enable_audio_listener_components: vec![41],
            }
        );
    }

    #[test]
    fn transition_validates_call_order_and_delta() {
        let mut transition = runtime(0, 0, false, vec![]);
        assert_eq!(
            transition.tick(0.1, false),
            Err(TransitionError::NotStarted)
        );
        transition.begin().unwrap();
        assert_eq!(
            transition.tick(f64::NAN, false),
            Err(TransitionError::InvalidDeltaTime)
        );
        assert_eq!(
            transition.tick(-0.1, false),
            Err(TransitionError::InvalidDeltaTime)
        );
    }

    #[test]
    fn transition_rejects_elapsed_time_overflow_and_terminal_ticks() {
        let mut transition = runtime(0, 0, false, vec![]);
        transition.begin().unwrap();
        assert_eq!(
            transition.tick(f64::MAX, false),
            Ok(TransitionCommand::Wait {
                elapsed_seconds: f64::MAX,
            })
        );
        assert_eq!(
            transition.tick(f64::MAX, false),
            Err(TransitionError::ElapsedTimeOverflow)
        );
        assert_eq!(transition.elapsed_seconds(), f64::MAX);

        transition.tick(0.0, true).unwrap();
        assert_eq!(
            transition.tick(f64::NAN, false),
            Err(TransitionError::AlreadyStarted)
        );
    }

    #[test]
    fn original_loading_buffer_exposes_transition_runtime_data() {
        let Some(root) = ksp_assets::install_root() else {
            eprintln!("SKIP: KSP install/export is unavailable");
            return;
        };
        let assets_root = root.join("Assets");
        let scene_path = assets_root.join("_Scenes/loadingBuffer.unity");
        let loaded = load_loading_buffer(&scene_path, &assets_root)
            .unwrap_or_else(|error| panic!("cannot load original loadingBuffer scene: {error}"));

        assert!(!loaded.assets.documents.documents().is_empty());
        assert!(
            loaded
                .assets
                .graph
                .nodes
                .iter()
                .any(|node| node.name == "AudioListener")
        );
        assert!(!loaded.audio.listeners.is_empty());
        assert!(loaded.audio.requires_audio_listener);
        assert_eq!(loaded.render.active_camera_count, 0);
        assert_eq!(loaded.render.active_enabled_renderer_count, 0);
        assert!(!loaded.render.has_canvas_graphics);
        assert!(!loaded.render.can_present_scene());

        let mut transition = LoadingBufferRuntime::from_loaded(&loaded);
        assert_eq!(
            transition.begin().unwrap(),
            TransitionCommand::Begin {
                presentation: TransitionPresentation::KeepHostPresentation,
                enable_audio_listener_components: loaded
                    .audio
                    .listeners
                    .iter()
                    .filter(|listener| listener.active_in_hierarchy && listener.enabled)
                    .map(|listener| listener.component_id)
                    .collect(),
            }
        );
        assert_eq!(
            transition.tick(0.0, true).unwrap(),
            TransitionCommand::HandoffToDestination
        );
    }
}
