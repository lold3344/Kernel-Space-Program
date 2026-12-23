use std::{collections::HashMap, fs, path::PathBuf};

use crate::{
    guid::GuidIndex,
    material::{self, Material},
    mesh::Mesh,
    scene_graph::{AssetRef, SceneGraph},
    texture::{self, Texture},
    unity,
};

#[derive(Debug)]
pub struct MeshInstance {
    pub game_object_id: i64,
    pub transform_id: i64,
    pub world_matrix: [[f64; 4]; 4],
    pub active: bool,
    pub mesh_index: usize,
    pub layer: u8,
    pub renderer_id: i64,
    pub renderer_enabled: bool,
    /// One entry per submesh; absent or failed materials remain None.
    pub submesh_materials: Vec<Option<usize>>,
}

#[derive(Debug)]
pub struct SceneMaterial {
    pub material: Material,
    pub diffuse_texture: Option<usize>,
    pub transparent: bool,
}

#[derive(Debug)]
pub struct MeshFailure {
    pub game_object_id: i64,
    pub file_id: i64,
    pub guid: Option<String>,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct SceneMeshes {
    pub meshes: Vec<Mesh>,
    pub instances: Vec<MeshInstance>,
    pub materials: Vec<SceneMaterial>,
    pub textures: Vec<Texture>,
    pub failures: Vec<MeshFailure>,
}

impl SceneMeshes {
    pub fn load(graph: &SceneGraph, index: &GuidIndex) -> Self {
        Self::load_filtered(graph, index, false)
    }

    pub fn load_active(graph: &SceneGraph, index: &GuidIndex) -> Self {
        Self::load_filtered(graph, index, true)
    }

    fn load_filtered(graph: &SceneGraph, index: &GuidIndex, active_only: bool) -> Self {
        let mut output = Self::default();
        let mut loaded: HashMap<(PathBuf, i64), usize> = HashMap::new();
        let mut loaded_materials = HashMap::new();
        let mut loaded_textures = HashMap::new();
        let mut tinted_textures = HashMap::new();
        for node in &graph.nodes {
            if active_only && !node.active_in_hierarchy {
                continue;
            }
            for renderer in &node.renderers {
                let Some(reference) = &renderer.mesh else {
                    continue;
                };
                let result = (|| -> Result<usize, String> {
                    let guid = reference
                        .guid
                        .as_deref()
                        .ok_or("local mesh reference is unsupported")?;
                    let path = index
                        .resolve(guid)
                        .ok_or_else(|| format!("unknown mesh GUID {guid}"))?;
                    let key = (path.to_path_buf(), reference.file_id);
                    if let Some(&mesh_index) = loaded.get(&key) {
                        return Ok(mesh_index);
                    }
                    let content = fs::read_to_string(path)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    let docs = unity::parse(&content)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    let doc = docs
                        .iter()
                        .find(|doc| doc.file_id == reference.file_id)
                        .ok_or_else(|| {
                            format!(
                                "{}: missing mesh file ID {}",
                                path.display(),
                                reference.file_id
                            )
                        })?;
                    let mesh = Mesh::decode(doc)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    let mesh_index = output.meshes.len();
                    output.meshes.push(mesh);
                    loaded.insert(key, mesh_index);
                    Ok(mesh_index)
                })();
                match result {
                    Ok(mesh_index) => {
                        let mut slots = Vec::new();
                        for submesh in 0..output.meshes[mesh_index].submeshes.len() {
                            let material = renderer.materials.get(submesh).and_then(Option::as_ref);
                            let resolved = material.and_then(|reference| {
                                match load_material(
                                    reference,
                                    node.game_object_id,
                                    index,
                                    &mut output,
                                    &mut loaded_materials,
                                    &mut loaded_textures,
                                    &mut tinted_textures,
                                ) {
                                    Ok(value) => Some(value),
                                    Err(message) => {
                                        output.failures.push(MeshFailure {
                                            game_object_id: node.game_object_id,
                                            file_id: reference.file_id,
                                            guid: reference.guid.clone(),
                                            message,
                                        });
                                        None
                                    }
                                }
                            });
                            slots.push(resolved);
                        }
                        output.instances.push(MeshInstance {
                            game_object_id: node.game_object_id,
                            transform_id: node.transform_id,
                            world_matrix: node.world_matrix,
                            active: node.active_in_hierarchy,
                            mesh_index,
                            layer: node.layer,
                            renderer_id: renderer.component_id,
                            renderer_enabled: renderer.enabled,
                            submesh_materials: slots,
                        });
                    }
                    Err(message) => output.failures.push(MeshFailure {
                        game_object_id: node.game_object_id,
                        file_id: reference.file_id,
                        guid: reference.guid.clone(),
                        message,
                    }),
                }
            }
        }
        output
    }
}

fn load_material(
    reference: &AssetRef,
    game_object_id: i64,
    index: &GuidIndex,
    output: &mut SceneMeshes,
    materials: &mut HashMap<(PathBuf, i64), usize>,
    textures: &mut HashMap<PathBuf, usize>,
    tinted: &mut HashMap<(Option<usize>, [u64; 4]), usize>,
) -> Result<usize, String> {
    let guid = reference
        .guid
        .as_deref()
        .ok_or("local material reference is unsupported")?;
    let path = index
        .resolve(guid)
        .ok_or_else(|| format!("unknown material GUID {guid}"))?;
    let key = (path.to_path_buf(), reference.file_id);
    if let Some(&id) = materials.get(&key) {
        return Ok(id);
    }
    let content = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let material = material::parse(&content).map_err(|e| format!("{}: {e}", path.display()))?;
    if material.file_id != reference.file_id {
        return Err(format!(
            "{}: missing material file ID {}",
            path.display(),
            reference.file_id
        ));
    }
    let mut diffuse_texture = None;
    if let Some(env) = material
        .textures
        .get("_MainTex")
        .filter(|env| env.texture.file_id != 0)
    {
        let result = (|| -> Result<usize, String> {
            let guid = env
                .texture
                .guid
                .as_deref()
                .ok_or("local diffuse texture reference is unsupported")?;
            let path = index
                .resolve(guid)
                .ok_or_else(|| format!("unknown texture GUID {guid}"))?;
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            {
                return Err(format!("{}: diffuse texture is not PNG", path.display()));
            }
            if let Some(&id) = textures.get(path) {
                return Ok(id);
            }
            let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let texture =
                texture::decode_png(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            let id = output.textures.len();
            output.textures.push(texture);
            textures.insert(path.to_path_buf(), id);
            Ok(id)
        })();
        match result {
            Ok(id) => diffuse_texture = Some(id),
            Err(message) => output.failures.push(MeshFailure {
                game_object_id,
                file_id: env.texture.file_id,
                guid: env.texture.guid.clone(),
                message,
            }),
        }
    }
    let shader_source = material
        .shader
        .guid
        .as_deref()
        .and_then(|guid| index.resolve(guid))
        .and_then(|path| fs::read_to_string(path).ok());
    let transparent = material_is_transparent(&material, shader_source.as_deref());
    // Bake tint into a material-local texture because the existing renderer only
    // accepts a texture per draw. Opaque shaders often use texture alpha as gloss.
    let tint = material.colors.get("_Color").copied().unwrap_or([1.0; 4]);
    let needs_tint = tint != [1.0; 4];
    if diffuse_texture.is_none() || needs_tint {
        // Cache the tinted texture by (source, quantised tint) so identical
        // materials share one RGBA copy instead of cloning per material.
        let tint_key = [
            tint[0].to_bits(),
            tint[1].to_bits(),
            tint[2].to_bits(),
            tint[3].to_bits(),
        ];
        let cache_key = (diffuse_texture, tint_key);
        if let Some(&cached) = tinted.get(&cache_key) {
            diffuse_texture = Some(cached);
        } else {
            let source = diffuse_texture.map(|id| &output.textures[id]);
            let mut texture = source
                .map(|t| crate::texture::Texture {
                    width: t.width,
                    height: t.height,
                    rgba: t.rgba.clone(),
                    srgb: t.srgb,
                })
                .unwrap_or(crate::texture::Texture {
                    width: 1,
                    height: 1,
                    rgba: vec![255; 4],
                    srgb: false,
                });
            for pixel in texture.rgba.chunks_exact_mut(4) {
                for channel in 0..4 {
                    let factor = if channel == 3 && !transparent {
                        1.0
                    } else {
                        tint[channel].clamp(0.0, 1.0)
                    };
                    pixel[channel] = (f64::from(pixel[channel]) * factor).round() as u8;
                }
            }
            let id = output.textures.len();
            output.textures.push(texture);
            tinted.insert(cache_key, id);
            diffuse_texture = Some(id);
        }
    }
    let id = output.materials.len();
    output.materials.push(SceneMaterial {
        material,
        diffuse_texture,
        transparent,
    });
    materials.insert(key, id);
    Ok(id)
}

// RenderType is authoritative: alpha in opaque textures can be gloss, not coverage.
fn material_is_transparent(material: &Material, shader: Option<&str>) -> bool {
    if let Some(tag) = material.render_type.as_deref() {
        return tag.eq_ignore_ascii_case("transparent");
    }
    if material.render_queue >= 0 {
        return material.render_queue >= 3000;
    }
    if let Some(mode) = material.floats.get("_Mode") {
        return *mode == 2.0 || *mode == 3.0;
    }
    shader
        .and_then(|source| {
            source
                .lines()
                .find(|line| line.contains("Tags") && line.contains("RenderType"))
        })
        .is_some_and(|line| {
            line.contains("\"Transparent\"") && !line.contains("\"TransparentCutout\"")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scene_graph::SceneGraph, unity::Scene};

    #[test]
    fn inspect_orbit_materials() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let root = root.join("Assets");
        let root = root.as_path();
        let Ok(input) = fs::read_to_string(root.join("_Scenes/kspMainMenu.unity")) else {
            return;
        };
        let mut graph =
            SceneGraph::from_scene(&Scene::from_documents(unity::parse(&input).unwrap()).unwrap())
                .unwrap();
        let id = graph
            .nodes
            .iter()
            .find(|n| n.name == "OrbitScene")
            .unwrap()
            .game_object_id;
        graph.set_active(id, true).unwrap();
        graph.nodes.retain(|n| n.active_in_hierarchy);
        let index = GuidIndex::scan(root).unwrap();
        let meshes = SceneMeshes::load(&graph, &index);
        for (name, transparent) in [
            ("MunScaledSpace", false),
            ("pasted_visor", true),
            ("logofullred", true),
            ("XP", false),
        ] {
            let material = meshes
                .materials
                .iter()
                .find(|m| m.material.name == name)
                .unwrap();
            assert_eq!(material.transparent, transparent, "{name}");
        }
        let eyes = meshes
            .instances
            .iter()
            .flat_map(|instance| instance.submesh_materials.iter())
            .flatten()
            .map(|&material_id| &meshes.materials[material_id])
            .find(|material| material.material.name == "mat_eyes01_5")
            .expect("OrbitScene renderer material reference should load mat_eyes01_5");
        assert_eq!(
            meshes.textures[eyes.diffuse_texture.expect("eye diffuse texture")].rgba,
            [29, 29, 29, 255]
        );
    }

    #[test]
    fn missing_material_reference_is_reported_without_loading_a_material() {
        let reference = AssetRef {
            file_id: 2100000,
            guid: Some("00000000000000000000000000000000".to_owned()),
        };
        let mut output = SceneMeshes::default();
        let mut materials = HashMap::new();
        let mut textures = HashMap::new();
        let mut tinted = HashMap::new();

        let error = load_material(
            &reference,
            42,
            &GuidIndex::default(),
            &mut output,
            &mut materials,
            &mut textures,
            &mut tinted,
        )
        .unwrap_err();

        assert_eq!(
            error,
            "unknown material GUID 00000000000000000000000000000000"
        );
        assert!(output.materials.is_empty());
        assert!(output.textures.is_empty());
    }

    #[test]
    fn original_menu_logo_mesh_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let root = root.join("Assets");
        let root = root.as_path();
        let Ok(input) = fs::read_to_string(root.join("_Scenes/kspMainMenu.unity")) else {
            return;
        };
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let graph = SceneGraph::from_scene(&scene).unwrap();
        let logo = SceneGraph {
            nodes: graph
                .nodes
                .into_iter()
                .filter(|n| n.name == "logo")
                .collect(),
        };
        let meshes = SceneMeshes::load(&logo, &GuidIndex::scan(root).unwrap());
        assert!(!meshes.instances.is_empty(), "{:?}", meshes.failures);
        assert!(meshes.meshes.iter().any(|mesh| !mesh.indices.is_empty()));
    }

    #[test]
    fn original_menu_links_mun_mesh_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let root = root.join("Assets");
        let root = root.as_path();
        let Ok(input) = fs::read_to_string(root.join("_Scenes/kspMainMenu.unity")) else {
            return;
        };
        let graph =
            SceneGraph::from_scene(&Scene::from_documents(unity::parse(&input).unwrap()).unwrap())
                .unwrap();
        let mun = SceneGraph {
            nodes: graph
                .nodes
                .into_iter()
                .filter(|n| n.game_object_id == 2)
                .collect(),
        };
        let meshes = SceneMeshes::load(&mun, &GuidIndex::scan(root).unwrap());
        assert_eq!(meshes.instances.len(), 1, "{:?}", meshes.failures);
        let instance = &meshes.instances[0];
        assert_eq!(
            instance.submesh_materials.len(),
            meshes.meshes[instance.mesh_index].submeshes.len()
        );
        let material = &meshes.materials[instance.submesh_materials[0].expect("Mun material")];
        assert_eq!(material.material.name, "MunScaledSpace");
        let texture = &meshes.textures[material.diffuse_texture.expect("Mun diffuse PNG")];
        assert!(texture.width > 0 && texture.height > 0);
        assert_eq!(
            meshes.meshes[meshes.instances[0].mesh_index]
                .positions
                .len(),
            16131
        );
    }
}
