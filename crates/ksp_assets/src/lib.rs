pub mod asset_parser;
pub mod config;
pub mod exported;
pub mod flight_scene;
pub mod guid;
pub mod material;
pub mod mesh;
pub mod prefab;
pub mod prefab_spawn;
pub mod scene_graph;
pub mod scene_meshes;
pub mod texture;
pub mod ui;
pub mod unity;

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
        let documents = prefab::expand(source, |guid| {
            let path = index
                .resolve(guid)
                .ok_or_else(|| format!("unresolved GUID {guid}"))?;
            std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
        })?;
        let mut graph = scene_graph::SceneGraph::from_scene(&documents)?;
        configure(&documents, &mut graph);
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
