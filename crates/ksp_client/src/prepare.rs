use ksp_assets::scene_meshes::SceneMeshes;
use ksp_render::scene::Vertex;

pub struct PreparedDraw {
    pub game_object_id: i64,
    // 3.7: cache key for GPU-dedup. Identical (mesh, submesh, texture) draws
    // share ONE GPU buffer instead of re-uploading vertices+texture.
    pub mesh_index: usize,
    pub submesh_index: usize,
    pub vertices: std::sync::Arc<Vec<Vertex>>,
    pub indices: std::sync::Arc<Vec<u32>>,
    /// Submesh-mapped texture (the material's diffuse). Distinct submeshes of a
    /// mesh may use different textures, so the GPU cache keys on it too.
    pub texture_index: usize,
    pub world_matrix: [[f64; 4]; 4],
    pub layer: u8,
    pub transparent: bool,
}

pub fn prepare(scene: &SceneMeshes) -> Vec<PreparedDraw> {
    let mut draws = Vec::new();
    // Per-mesh GPU-buffer cache: one upload per unique (mesh, submesh,
    // material UV) instead of one per draw-instance (3.7). Vertex/UV data and
    // index slices are wrapped in Arc so every instance of the same mesh borrows
    // the same allocation.
    let mut vertex_cache: std::collections::HashMap<(usize, [u64; 4]), std::sync::Arc<Vec<Vertex>>> =
        std::collections::HashMap::new();
    let mut index_cache: std::collections::HashMap<usize, std::sync::Arc<Vec<u32>>> =
        std::collections::HashMap::new();
    for instance in &scene.instances {
        if !instance.active || !instance.renderer_enabled {
            continue;
        }
        let mesh = &scene.meshes[instance.mesh_index];
        for (submesh_index, material_index) in instance.submesh_materials.iter().enumerate()
        {
            let Some(material) = material_index.map(|id| &scene.materials[id]) else {
                continue; // missing material: diagnosed once at load, not per draw
            };
            let Some(texture_index) = material.diffuse_texture else {
                continue; // missing diffuse texture: diagnosed once at load
            };
            let (scale, offset) = material
                .material
                .textures
                .get("_MainTex")
                .map(|env| (env.scale, env.offset))
                .unwrap_or(([1.0, 1.0], [0.0, 0.0]));
            // Quantise the UV transform into the vertex-cache key so a material
            // that only rescales UVs still shares the mesh's other buffers.
            let uv_key = [
                scale[0].to_bits(),
                scale[1].to_bits(),
                offset[0].to_bits(),
                offset[1].to_bits(),
            ];
            let vertices = vertex_cache
                .entry((instance.mesh_index, uv_key))
                .or_insert_with(|| {
                    std::sync::Arc::new(
                        mesh.positions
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
                            .collect(),
                    )
                })
                .clone();
            let indices = index_cache
                .entry(instance.mesh_index)
                .or_insert_with(|| std::sync::Arc::new(mesh.indices.clone()))
                .clone();
            draws.push(PreparedDraw {
                game_object_id: instance.game_object_id,
                mesh_index: instance.mesh_index,
                submesh_index,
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
