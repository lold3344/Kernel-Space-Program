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
    let mut vertex_cache: std::collections::HashMap<
        (usize, [u64; 4]),
        std::sync::Arc<Vec<Vertex>>,
    > = std::collections::HashMap::new();
    let mut index_cache: std::collections::HashMap<(usize, usize), std::sync::Arc<Vec<u32>>> =
        std::collections::HashMap::new();
    for instance in &scene.instances {
        if !instance.active || !instance.renderer_enabled {
            continue;
        }
        let mesh = &scene.meshes[instance.mesh_index];
        for (submesh_index, material_index) in instance.submesh_materials.iter().enumerate() {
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
                .entry((instance.mesh_index, submesh_index))
                .or_insert_with(|| {
                    let submesh = &mesh.submeshes[submesh_index];
                    std::sync::Arc::new(
                        mesh.indices
                            [submesh.first_index..submesh.first_index + submesh.index_count]
                            .iter()
                            .map(|&index| index + submesh.base_vertex)
                            .collect(),
                    )
                })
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

#[cfg(test)]
mod tests {
    use super::*;
    use ksp_assets::{
        material::{AssetReference, Material},
        mesh::{Mesh, SubMesh},
        scene_meshes::{MeshInstance, SceneMaterial},
        texture::Texture,
    };
    use std::sync::Arc;

    fn two_submesh_scene() -> SceneMeshes {
        SceneMeshes {
            meshes: vec![Mesh {
                name: "two submeshes".into(),
                positions: vec![[0.0; 3]; 6],
                normals: None,
                tangents: None,
                uv0: None,
                indices: vec![5, 2, 0, 1, 2, 1, 0, 0, 1, 2, 5],
                submeshes: vec![
                    SubMesh {
                        first_index: 1,
                        index_count: 3,
                        base_vertex: 0,
                    },
                    SubMesh {
                        first_index: 4,
                        index_count: 6,
                        base_vertex: 3,
                    },
                ],
            }],
            instances: (0..2)
                .map(|i| MeshInstance {
                    game_object_id: i as i64,
                    transform_id: i as i64,
                    world_matrix: std::array::from_fn(|row| {
                        std::array::from_fn(|col| if row == col { 1.0 } else { 0.0 })
                    }),
                    active: true,
                    mesh_index: 0,
                    layer: 0,
                    renderer_id: i as i64,
                    renderer_enabled: true,
                    submesh_materials: vec![Some(i), Some(1 - i)],
                })
                .collect(),
            materials: (0..2)
                .map(|i| SceneMaterial {
                    material: Material {
                        file_id: i as i64,
                        name: format!("material {i}"),
                        shader: AssetReference {
                            file_id: 0,
                            guid: None,
                            asset_type: None,
                        },
                        textures: Default::default(),
                        colors: Default::default(),
                        floats: Default::default(),
                        render_type: None,
                        render_queue: -1,
                    },
                    diffuse_texture: Some(i),
                    transparent: false,
                })
                .collect(),
            textures: (0..2)
                .map(|_| Texture {
                    width: 1,
                    height: 1,
                    rgba: vec![255; 4],
                    srgb: false,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn uses_submesh_ranges_and_base_vertices() {
        let draws = prepare(&two_submesh_scene());
        assert_eq!(draws.len(), 4);
        for instance in draws.chunks_exact(2) {
            assert_eq!(instance[0].submesh_index, 0);
            assert_eq!(instance[0].indices.as_slice(), &[2, 0, 1]);
            assert_eq!(instance[1].submesh_index, 1);
            assert_eq!(instance[1].indices.as_slice(), &[5, 4, 3, 3, 4, 5]);
        }
    }

    #[test]
    fn preserves_instance_basis_scale_signs_and_local_geometry() {
        let mut scene = two_submesh_scene();
        scene.meshes[0].positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [-1.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
        ];
        // A rotated, mirrored nonuniform basis, including hierarchy-induced shear.
        let world = [
            [0.0, -3.0, 0.5, 1e12 + 0.25],
            [-2.0, 0.0, 0.0, -7.0],
            [0.0, 0.0, 4.0, 11.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        scene.instances[1].world_matrix = world;
        let determinant = world[0][0] * (world[1][1] * world[2][2] - world[1][2] * world[2][1])
            - world[0][1] * (world[1][0] * world[2][2] - world[1][2] * world[2][0])
            + world[0][2] * (world[1][0] * world[2][1] - world[1][1] * world[2][0]);
        assert!(determinant < 0.0, "fixture should have mirrored handedness");
        let draws = prepare(&scene);
        for draw in &draws[2..] {
            assert_eq!(draw.world_matrix, world);
            assert!(
                draw.world_matrix[1][0] < 0.0,
                "negative X scale is preserved"
            );
            assert!(
                draw.world_matrix[0][1] < 0.0,
                "rotated negative Y scale is preserved"
            );
            for (vertex, position) in draw.vertices.iter().zip(&scene.meshes[0].positions) {
                assert_eq!(vertex.pos, *position);
            }
        }
        for submesh in 0..2 {
            assert!(Arc::ptr_eq(
                &draws[submesh].vertices,
                &draws[submesh + 2].vertices
            ));
            assert!(Arc::ptr_eq(
                &draws[submesh].indices,
                &draws[submesh + 2].indices
            ));
        }
    }

    #[test]
    fn shares_geometry_across_instances_with_different_textures() {
        let draws = prepare(&two_submesh_scene());
        assert_eq!(draws.len(), 4);
        assert_ne!(draws[0].game_object_id, draws[2].game_object_id);
        for submesh in 0..2 {
            let first = &draws[submesh];
            let second = &draws[submesh + 2];
            assert_ne!(first.texture_index, second.texture_index);
            assert!(Arc::ptr_eq(&first.indices, &second.indices));
            assert!(Arc::ptr_eq(&first.vertices, &second.vertices));
        }
        assert!(!Arc::ptr_eq(&draws[0].indices, &draws[1].indices));
        assert!(Arc::ptr_eq(&draws[0].vertices, &draws[1].vertices));
    }
}
