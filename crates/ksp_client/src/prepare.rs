use ksp_assets::scene_meshes::SceneMeshes;
use ksp_render::scene::Vertex;

pub struct PreparedDraw {
    pub game_object_id: i64,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub texture_index: usize,
    pub world_matrix: [[f64; 4]; 4],
    pub layer: u8,
    pub transparent: bool,
}

pub fn prepare(scene: &SceneMeshes) -> Vec<PreparedDraw> {
    let mut draws = Vec::new();
    for instance in &scene.instances {
        if !instance.active || !instance.renderer_enabled {
            continue;
        }
        let mesh = &scene.meshes[instance.mesh_index];
        for (submesh, material_index) in mesh.submeshes.iter().zip(&instance.submesh_materials) {
            let Some(material) = material_index.map(|id| &scene.materials[id]) else {
                eprintln!("Scene object {}: missing material", instance.game_object_id);
                continue;
            };
            let Some(texture_index) = material.diffuse_texture else {
                eprintln!(
                    "Scene object {}: missing diffuse texture",
                    instance.game_object_id
                );
                continue;
            };
            let (scale, offset) = material
                .material
                .textures
                .get("_MainTex")
                .map(|env| (env.scale, env.offset))
                .unwrap_or(([1.0, 1.0], [0.0, 0.0]));
            let vertices = mesh
                .positions
                .iter()
                .enumerate()
                .map(|(i, &pos)| {
                    let uv = mesh
                        .uv0
                        .as_ref()
                        .and_then(|uvs| uvs.get(i))
                        .copied()
                        .unwrap_or([0.0; 2]);
                    Vertex {
                        pos,
                        uv: [
                            (f64::from(uv[0]) * scale[0] + offset[0]) as f32,
                            1.0 - (f64::from(uv[1]) * scale[1] + offset[1]) as f32,
                        ],
                    }
                })
                .collect();
            let indices = mesh.indices
                [submesh.first_index..submesh.first_index + submesh.index_count]
                .iter()
                .map(|index| index + submesh.base_vertex)
                .collect();
            draws.push(PreparedDraw {
                game_object_id: instance.game_object_id,
                vertices,
                indices,
                texture_index,
                world_matrix: instance.world_matrix,
                layer: instance.layer,
                transparent: material.transparent,
            });
        }
    }
    draws
}
