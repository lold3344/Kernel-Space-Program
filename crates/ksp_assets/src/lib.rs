pub mod animation;
pub mod asset_parser;
pub mod config;
pub mod flight_scene;
pub mod guid;
pub mod legacy_text_mesh;
pub mod material;
pub mod mesh;
pub mod prefab;
pub mod scene_graph;
pub mod scene_meshes;
pub mod space_center;
pub mod texture;
pub mod ui;
pub mod unity;

/// KSP asset root for tests that read real files. Uses `KSP_DIR`, falling back
/// to the standard AssetRipper export. Returns `Some` only when the directory
/// exists; `None` tells the test that game data is unavailable on this machine
/// so it can be ignored instead of failing silently.
pub fn install_root() -> Option<std::path::PathBuf> {
    let root = std::env::var("KSP_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from("C:/MGames/In Development/Kerbal Space Program")
        });
    std::path::Path::new(&root).is_dir().then_some(root)
}

/// Locate recovered runtime data shipped outside the repository by the local
/// KSP extraction workflow. The exporter output remains in the approved temp
/// directory and is never copied into source control.
pub fn recovered_menu_data() -> Option<std::path::PathBuf> {
    std::env::var_os("KSP_MENU_DATA")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            let path = std::env::var_os("LOCALAPPDATA")
                .map(std::path::PathBuf::from)?
                .join("Temp/opencode/ksp_menu_reusable_proof/ksp_mainmenu_recovered.json");
            path.is_file().then_some(path)
        })
}

/// Locate recovered loading UI data outside source control.
pub fn recovered_loading_data() -> Option<std::path::PathBuf> {
    std::env::var_os("KSP_LOADING_DATA")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            let path = std::env::var_os("LOCALAPPDATA")
                .map(std::path::PathBuf::from)?
                .join("Temp/opencode/ksp_loading_recovery/ksp_loading_recovered.json");
            path.is_file().then_some(path)
        })
}

pub struct SceneAssets {
    pub documents: unity::Scene,
    pub graph: scene_graph::SceneGraph,
    pub cameras: Vec<scene_graph::Camera>,
    pub meshes: scene_meshes::SceneMeshes,
    pub ui: ui::UiComponents,
}

impl SceneAssets {
    pub fn collect(
        source: &unity::Scene,
        index: &guid::GuidIndex,
        configure: impl FnOnce(&unity::Scene, &mut scene_graph::SceneGraph),
    ) -> Result<Self, String> {
        Self::try_collect(source, index, |scene, graph| {
            configure(scene, graph);
            Ok(())
        })
    }

    pub fn try_collect(
        source: &unity::Scene,
        index: &guid::GuidIndex,
        configure: impl FnOnce(&unity::Scene, &mut scene_graph::SceneGraph) -> Result<(), String>,
    ) -> Result<Self, String> {
        let documents = prefab::expand(source, |guid| {
            let path = index
                .resolve(guid)
                .ok_or_else(|| format!("unresolved GUID {guid}"))?;
            std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
        })?;
        let mut graph = scene_graph::SceneGraph::from_scene(&documents)?;
        configure(&documents, &mut graph)?;
        let cameras = graph.cameras(&documents)?;
        let meshes = scene_meshes::SceneMeshes::load_active(&graph, index);
        let ui = ui::UiComponents::from_scene(&documents);
        Ok(Self {
            documents,
            graph,
            cameras,
            meshes,
            ui,
        })
    }
}
