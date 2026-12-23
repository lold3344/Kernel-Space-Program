//! A snapshot of Unity scene hierarchy. Matrices use column vectors and parent * local.
//! RectTransform layout is retained as serialized YAML; no canvas layout is performed.

use crate::unity::Scene;
use std::collections::{HashMap, HashSet};
use yaml_rust2::Yaml;

#[derive(Debug, Clone, PartialEq)]
pub struct AssetRef {
    pub file_id: i64,
    pub guid: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub game_object_id: i64,
    pub transform_id: i64,
    pub name: String,
    pub layer: u8,
    pub renderers: Vec<Renderer>,
    pub active_self: bool,
    pub active_in_hierarchy: bool,
    pub parent: Option<i64>, // transform file ID
    pub local_position: [f64; 3],
    pub local_rotation: [f64; 4], // x, y, z, w
    pub local_scale: [f64; 3],
    pub local_matrix: [[f64; 4]; 4], // row, column
    pub world_matrix: [[f64; 4]; 4],
    /// Original RectTransform mapping, including anchors, pivot and size delta.
    pub rect_transform: Option<Yaml>,
    pub cameras: Vec<i64>,
    pub meshes: Vec<AssetRef>,
    pub materials: Vec<AssetRef>,
}

/// A renderer and its ordered material slots. Null slots remain None.
#[derive(Debug, Clone)]
pub struct Renderer {
    pub component_id: i64,
    pub enabled: bool,
    pub mesh: Option<AssetRef>,
    pub materials: Vec<Option<AssetRef>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub component_id: i64,
    pub transform_id: i64,
    pub enabled: bool,
    pub active_in_hierarchy: bool,
    pub orthographic: bool,
    pub orthographic_size: f64,
    pub field_of_view_degrees: f64,
    pub near: f64,
    pub far: f64,
    pub depth: f64,
    pub culling_mask: u32,
    pub clear_flags: i64,
    pub background_color: [f32; 4],
    pub world_matrix: [[f64; 4]; 4],
}

#[derive(Debug)]
pub struct SceneGraph {
    pub nodes: Vec<Node>,
}

fn reference(value: &Yaml) -> Option<AssetRef> {
    let file_id = value["fileID"].as_i64()?;
    if file_id == 0 {
        return None;
    }
    Some(AssetRef {
        file_id,
        guid: value["guid"].as_str().map(str::to_owned),
    })
}

fn number(value: &Yaml) -> Option<f64> {
    value.as_i64().map(|n| n as f64).or_else(|| value.as_f64())
}

fn vector<const N: usize>(value: &Yaml, keys: [&str; N]) -> Option<[f64; N]> {
    let mut result = [0.0; N];
    for (i, key) in keys.iter().enumerate() {
        result[i] = number(&value[*key])?;
        if !result[i].is_finite() {
            return None;
        }
    }
    Some(result)
}

pub fn matrix(p: [f64; 3], q: [f64; 4], s: [f64; 3]) -> [[f64; 4]; 4] {
    let [x, y, z, w] = q;
    [
        [
            (1.0 - 2.0 * (y * y + z * z)) * s[0],
            2.0 * (x * y - z * w) * s[1],
            2.0 * (x * z + y * w) * s[2],
            p[0],
        ],
        [
            2.0 * (x * y + z * w) * s[0],
            (1.0 - 2.0 * (x * x + z * z)) * s[1],
            2.0 * (y * z - x * w) * s[2],
            p[1],
        ],
        [
            2.0 * (x * z - y * w) * s[0],
            2.0 * (y * z + x * w) * s[1],
            (1.0 - 2.0 * (x * x + y * y)) * s[2],
            p[2],
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub fn multiply(a: [[f64; 4]; 4], b: [[f64; 4]; 4]) -> [[f64; 4]; 4] {
    let mut result = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            for (k, row) in b.iter().enumerate() {
                result[i][j] += a[i][k] * row[j];
            }
        }
    }
    result
}

impl SceneGraph {
    /// Sets a GameObject's local active state and updates its subtree.
    /// The ID is a GameObject file ID, not a Transform file ID.
    pub fn set_active(&mut self, game_object_id: i64, active: bool) -> Result<(), String> {
        let root = self
            .nodes
            .iter()
            .position(|node| node.game_object_id == game_object_id)
            .ok_or_else(|| format!("missing GameObject {game_object_id}"))?;
        let mut ids = HashMap::new();
        let mut children: HashMap<i64, Vec<usize>> = HashMap::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if ids.insert(node.transform_id, index).is_some() {
                return Err(format!("duplicate transform {}", node.transform_id));
            }
            if let Some(parent) = node.parent {
                children.entry(parent).or_default().push(index);
            }
        }
        let mut ancestors = HashSet::new();
        let mut parent = self.nodes[root].parent;
        while let Some(id) = parent {
            let index = *ids
                .get(&id)
                .ok_or_else(|| format!("dangling parent {id}"))?;
            if !ancestors.insert(index) {
                return Err(format!("transform cycle at {id}"));
            }
            parent = self.nodes[index].parent;
        }
        let parent_active = self.nodes[root]
            .parent
            .map(|id| self.nodes[ids[&id]].active_in_hierarchy)
            .unwrap_or(true);
        // Validate the subtree before changing any state, including in publicly modified graphs.
        let mut order = Vec::new();
        let mut stack = vec![root];
        let mut visited = HashSet::new();
        while let Some(index) = stack.pop() {
            if !visited.insert(index) {
                return Err(format!(
                    "transform cycle at {}",
                    self.nodes[index].transform_id
                ));
            }
            order.push(index);
            if let Some(descendants) = children.get(&self.nodes[index].transform_id) {
                stack.extend(descendants.iter().copied());
            }
        }
        self.nodes[root].active_self = active;
        self.nodes[root].active_in_hierarchy = parent_active && active;
        for index in order.into_iter().skip(1) {
            let parent = ids[&self.nodes[index].parent.unwrap()];
            self.nodes[index].active_in_hierarchy =
                self.nodes[parent].active_in_hierarchy && self.nodes[index].active_self;
        }
        Ok(())
    }

    pub fn cameras(&self, scene: &Scene) -> Result<Vec<Camera>, String> {
        let mut cameras = Vec::new();
        for node in &self.nodes {
            for &id in &node.cameras {
                let doc = scene
                    .document(id)
                    .ok_or_else(|| format!("missing camera {id}"))?;
                let data = &doc.data["Camera"];
                let scalar = |name: &str| {
                    number(&data[name])
                        .filter(|value| value.is_finite())
                        .ok_or_else(|| format!("camera {id}: invalid {name}"))
                };
                let integer = |name: &str| {
                    data[name]
                        .as_i64()
                        .ok_or_else(|| format!("camera {id}: invalid {name}"))
                };
                let near = scalar("near clip plane")?;
                let far = scalar("far clip plane")?;
                let orthographic = integer("orthographic")? != 0;
                if (!orthographic && near <= 0.0) || far <= near {
                    return Err(format!("camera {id}: invalid clipping range"));
                }
                let culling_mask = data["m_CullingMask"]["m_Bits"]
                    .as_i64()
                    // Unity exports the same layer bits as either signed or unsigned integers.
                    .filter(|&v| (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&v))
                    .map(|v| v as u32)
                    .ok_or_else(|| format!("camera {id}: invalid culling mask"))?;
                let background = vector(&data["m_BackGroundColor"], ["r", "g", "b", "a"])
                    .ok_or_else(|| format!("camera {id}: invalid m_BackGroundColor"))?;
                let background_color = background.map(|component| component as f32);
                if !background_color
                    .iter()
                    .all(|component| component.is_finite())
                {
                    return Err(format!("camera {id}: invalid m_BackGroundColor"));
                }
                cameras.push(Camera {
                    component_id: id,
                    transform_id: node.transform_id,
                    enabled: integer("m_Enabled")? != 0,
                    active_in_hierarchy: node.active_in_hierarchy,
                    orthographic,
                    orthographic_size: scalar("orthographic size")?,
                    field_of_view_degrees: scalar("field of view")?,
                    near,
                    far,
                    depth: scalar("m_Depth")?,
                    culling_mask,
                    clear_flags: integer("m_ClearFlags")?,
                    background_color,
                    world_matrix: node.world_matrix,
                });
            }
        }
        cameras.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        Ok(cameras)
    }

    /// Builds a graph or reports malformed, dangling, inconsistent, or cyclic hierarchy links.
    /// World matrices preserve shear caused by rotated children of non-uniformly scaled parents.
    pub fn from_scene(scene: &Scene) -> Result<Self, String> {
        if scene.documents().iter().any(|d| d.class_id == 1001) {
            return Err(
                "scene contains unexpanded PrefabInstance; call prefab::expand first".into(),
            );
        }
        let mut nodes = Vec::new();
        let mut ids = HashMap::new();
        let mut owners = HashSet::new();
        for doc in scene
            .documents()
            .iter()
            .filter(|d| d.class_id == 4 || d.class_id == 224)
        {
            let key = if doc.class_id == 4 {
                "Transform"
            } else {
                "RectTransform"
            };
            let data = &doc.data[key];
            let owner = reference(&data["m_GameObject"])
                .ok_or_else(|| format!("transform {} has no GameObject", doc.file_id))?;
            if owner.guid.is_some() {
                return Err(format!("transform {} has external GameObject", doc.file_id));
            }
            let object = scene
                .document(owner.file_id)
                .filter(|d| d.class_id == 1)
                .ok_or_else(|| {
                    format!(
                        "transform {} has dangling GameObject {}",
                        doc.file_id, owner.file_id
                    )
                })?;
            if !owners.insert(owner.file_id) {
                return Err(format!(
                    "GameObject {} has multiple transforms",
                    owner.file_id
                ));
            }
            let go = &object.data["GameObject"];
            let p = vector(&data["m_LocalPosition"], ["x", "y", "z"])
                .ok_or_else(|| format!("transform {} has invalid position", doc.file_id))?;
            let q = vector(&data["m_LocalRotation"], ["x", "y", "z", "w"])
                .ok_or_else(|| format!("transform {} has invalid rotation", doc.file_id))?;
            let s = vector(&data["m_LocalScale"], ["x", "y", "z"])
                .ok_or_else(|| format!("transform {} has invalid scale", doc.file_id))?;
            let father = &data["m_Father"];
            let parent_ref = reference(father);
            if father["fileID"].as_i64().is_none() {
                return Err(format!("transform {} has invalid father", doc.file_id));
            }
            if parent_ref.as_ref().is_some_and(|r| r.guid.is_some()) {
                return Err(format!("transform {} has external father", doc.file_id));
            }
            let parent = parent_ref.map(|r| r.file_id);
            let active_self = match go["m_IsActive"].as_i64() {
                Some(0) => false,
                Some(1) => true,
                _ => {
                    return Err(format!(
                        "GameObject {} has invalid active state",
                        owner.file_id
                    ));
                }
            };
            let layer = match &go["m_Layer"] {
                Yaml::BadValue => 0,
                value => value
                    .as_i64()
                    .filter(|v| (0..32).contains(v))
                    .ok_or_else(|| format!("GameObject {} has invalid layer", owner.file_id))?
                    as u8,
            };
            let mut renderers = Vec::new();
            let mut filter_mesh = None;
            let mut cameras = Vec::new();
            let mut meshes = Vec::new();
            let mut materials = Vec::new();
            let components = go["m_Component"]
                .as_vec()
                .ok_or_else(|| format!("GameObject {} has invalid components", owner.file_id))?;
            let mut component_ids = HashSet::with_capacity(components.len());
            for entry in components {
                let r = reference(&entry["component"]).ok_or_else(|| {
                    format!("GameObject {} has null or invalid component", owner.file_id)
                })?;
                if r.guid.is_some() {
                    return Err(format!(
                        "GameObject {} has external component",
                        owner.file_id
                    ));
                }
                let component = scene.document(r.file_id).ok_or_else(|| {
                    format!(
                        "GameObject {} has dangling component {}",
                        owner.file_id, r.file_id
                    )
                })?;
                if !component_ids.insert(r.file_id) {
                    return Err(format!(
                        "GameObject {} has duplicate component {}",
                        owner.file_id, r.file_id
                    ));
                }
                let component_key = match component.class_id {
                    4 => "Transform",
                    224 => "RectTransform",
                    20 => "Camera",
                    33 => "MeshFilter",
                    23 => "MeshRenderer",
                    137 => "SkinnedMeshRenderer",
                    _ => continue,
                };
                let component_data = &component.data[component_key];
                if reference(&component_data["m_GameObject"])
                    .is_none_or(|r| r.guid.is_some() || r.file_id != owner.file_id)
                {
                    return Err(format!(
                        "component {} has inconsistent GameObject",
                        component.file_id
                    ));
                }
                match component.class_id {
                    20 => cameras.push(component.file_id),
                    33 | 137 => {
                        if let Some(r) = reference(&component_data["m_Mesh"]) {
                            if component.class_id == 33 {
                                filter_mesh = Some(r.clone());
                            }
                            meshes.push(r);
                        }
                    }
                    _ => {}
                }
                if matches!(component.class_id, 23 | 137) {
                    let slots: Vec<_> = component_data["m_Materials"]
                        .as_vec()
                        .map(|entries| entries.iter().map(reference).collect())
                        .unwrap_or_default();
                    materials.extend(slots.iter().flatten().cloned());
                    let enabled = match &component_data["m_Enabled"] {
                        Yaml::BadValue => true,
                        value => match value.as_i64() {
                            Some(0) => false,
                            Some(1) => true,
                            _ => {
                                return Err(format!(
                                    "renderer {} has invalid enabled state",
                                    component.file_id
                                ));
                            }
                        },
                    };
                    renderers.push(Renderer {
                        component_id: component.file_id,
                        enabled,
                        mesh: if component.class_id == 137 {
                            reference(&component_data["m_Mesh"])
                        } else {
                            None
                        },
                        materials: slots,
                    });
                }
            }
            if !component_ids.contains(&doc.file_id) {
                return Err(format!(
                    "GameObject {} does not list transform {}",
                    owner.file_id, doc.file_id
                ));
            }
            for renderer in &mut renderers {
                if scene
                    .document(renderer.component_id)
                    .is_some_and(|d| d.class_id == 23)
                {
                    renderer.mesh = filter_mesh.clone();
                }
            }
            let local = matrix(p, q, s);
            ids.insert(doc.file_id, nodes.len());
            nodes.push(Node {
                game_object_id: owner.file_id,
                transform_id: doc.file_id,
                name: go["m_Name"].as_str().unwrap_or("").to_owned(),
                layer,
                renderers,
                active_self,
                active_in_hierarchy: active_self,
                parent,
                local_position: p,
                local_rotation: q,
                local_scale: s,
                local_matrix: local,
                world_matrix: local,
                rect_transform: (doc.class_id == 224).then(|| data.clone()),
                cameras,
                meshes,
                materials,
            });
        }
        // Every GameObject must be represented, including isolated or malformed objects.
        for object in scene.documents().iter().filter(|d| d.class_id == 1) {
            if !owners.contains(&object.file_id) {
                return Err(format!("GameObject {} has no transform", object.file_id));
            }
        }
        let mut done = HashSet::new();
        for start in 0..nodes.len() {
            let mut path = Vec::new();
            let mut visiting = HashSet::new();
            let mut current = start;
            loop {
                if done.contains(&current) {
                    break;
                }
                if !visiting.insert(current) {
                    return Err(format!(
                        "transform cycle at {}",
                        nodes[current].transform_id
                    ));
                }
                path.push(current);
                match nodes[current].parent {
                    Some(id) => {
                        current = *ids.get(&id).ok_or_else(|| {
                            format!(
                                "transform {} has dangling parent {id}",
                                nodes[current].transform_id
                            )
                        })?
                    }
                    None => break,
                }
            }
            for index in path.into_iter().rev() {
                if let Some(parent) = nodes[index].parent {
                    let p = ids[&parent];
                    nodes[index].world_matrix =
                        multiply(nodes[p].world_matrix, nodes[index].local_matrix);
                    nodes[index].active_in_hierarchy =
                        nodes[p].active_in_hierarchy && nodes[index].active_self;
                }
                done.insert(index);
            }
        }
        Ok(Self { nodes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unity;

    fn graph(input: &str) -> Result<SceneGraph, String> {
        SceneGraph::from_scene(&Scene::from_documents(unity::parse(input).unwrap()).unwrap())
    }
    fn object(id: i64, transform: i64, active: i32, extras: &str) -> String {
        format!(
            "--- !u!1 &{id}\nGameObject:\n  m_Name: object{id}\n  m_IsActive: {active}\n  m_Component:\n  - component: {{fileID: {transform}}}\n{extras}"
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn transform(
        id: i64,
        owner: i64,
        parent: i64,
        class: i32,
        key: &str,
        pos: &str,
        scale: &str,
        extra: &str,
    ) -> String {
        format!(
            "--- !u!{class} &{id}\n{key}:\n  m_GameObject: {{fileID: {owner}}}\n  m_Father: {{fileID: {parent}}}\n  m_LocalPosition: {pos}\n  m_LocalRotation: {{x: 0, y: 0, z: 0, w: 1}}\n  m_LocalScale: {scale}\n{extra}"
        )
    }
    #[test]
    fn camera_background_and_layer_mask_are_validated() {
        let mut text = object(1, 2, 1, "  - component: {fileID: 5}\n");
        text += &transform(
            2,
            1,
            0,
            4,
            "Transform",
            "{x: 0, y: 0, z: 0}",
            "{x: 1, y: 1, z: 1}",
            "",
        );
        text += "--- !u!20 &5\nCamera:\n  m_GameObject: {fileID: 1}\n  m_Enabled: 1\n  orthographic: 0\n  orthographic size: 5\n  field of view: 60\n  near clip plane: 0.1\n  far clip plane: 100\n  m_Depth: 0\n  m_CullingMask: {m_Bits: 32}\n  m_ClearFlags: 2\n  m_BackGroundColor: {r: 0.25, g: 0.5, b: 1, a: 0.75}\n";
        let scene = Scene::from_documents(unity::parse(&text).unwrap()).unwrap();
        let camera = &SceneGraph::from_scene(&scene)
            .unwrap()
            .cameras(&scene)
            .unwrap()[0];
        assert_eq!(camera.background_color, [0.25, 0.5, 1.0, 0.75]);
        for (bits, expected) in [
            ("-1", Some(u32::MAX)),
            ("4294967295", Some(u32::MAX)),
            ("-2147483648", Some(1 << 31)),
            ("-2147483649", None),
            ("4294967296", None),
        ] {
            let input = text.replace("m_Bits: 32", &format!("m_Bits: {bits}"));
            let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
            let cameras = SceneGraph::from_scene(&scene).unwrap().cameras(&scene);
            match expected {
                Some(mask) => assert_eq!(cameras.unwrap()[0].culling_mask, mask),
                None => assert!(cameras.unwrap_err().contains("invalid culling mask")),
            }
        }
        let invalid = text.replace("b: 1, a:", "b: nope, a:");
        let scene = Scene::from_documents(unity::parse(&invalid).unwrap()).unwrap();
        assert!(
            SceneGraph::from_scene(&scene)
                .unwrap()
                .cameras(&scene)
                .unwrap_err()
                .contains("m_BackGroundColor")
        );
    }

    #[test]
    fn hierarchy_rect_and_assets() {
        let mut text = object(
            1,
            2,
            0,
            "  - component: {fileID: 5}\n  - component: {fileID: 6}\n  - component: {fileID: 7}\n",
        );
        text += &transform(
            2,
            1,
            0,
            4,
            "Transform",
            "{x: 10, y: 0, z: 0}",
            "{x: 2, y: 2, z: 2}",
            "",
        );
        text += &object(3, 4, 1, "");
        text += &transform(
            4,
            3,
            2,
            224,
            "RectTransform",
            "{x: 1, y: 0, z: 0}",
            "{x: 1, y: 1, z: 1}",
            "  m_AnchorMin: {x: 0, y: 0}\n",
        );
        text += "--- !u!20 &5\nCamera:\n  m_GameObject: {fileID: 1}\n--- !u!33 &6\nMeshFilter:\n  m_GameObject: {fileID: 1}\n  m_Mesh: {fileID: 123, guid: abc}\n--- !u!23 &7\nMeshRenderer:\n  m_GameObject: {fileID: 1}\n  m_Materials:\n  - {fileID: 456, guid: def}\n";
        let g = graph(&text).unwrap();
        assert_eq!(g.nodes[1].world_matrix[0][3], 12.0);
        assert!(!g.nodes[1].active_in_hierarchy);
        assert_eq!(
            g.nodes[1].rect_transform.as_ref().unwrap()["m_AnchorMin"]["x"].as_i64(),
            Some(0)
        );
        assert_eq!(g.nodes[0].cameras, [5]);
        assert_eq!(g.nodes[0].meshes[0].guid.as_deref(), Some("abc"));
        assert_eq!(g.nodes[0].materials[0].file_id, 456);
        assert_eq!(g.nodes[0].layer, 0);
        assert!(g.nodes[0].renderers[0].enabled);
        assert_eq!(g.nodes[0].renderers[0].mesh.as_ref().unwrap().file_id, 123);
        let updated = text
            .replace("m_Name: object1", "m_Name: object1\n  m_Layer: 5")
            .replace("MeshRenderer:\n", "MeshRenderer:\n  m_Enabled: 0\n")
            .replace(
                "  - {fileID: 456, guid: def}",
                "  - {fileID: 0}\n  - {fileID: 456, guid: def}",
            );
        let g = graph(&updated).unwrap();
        assert_eq!(g.nodes[0].layer, 5);
        assert!(!g.nodes[0].renderers[0].enabled);
        assert!(g.nodes[0].renderers[0].materials[0].is_none());
        assert_eq!(
            g.nodes[0].renderers[0].materials[1]
                .as_ref()
                .unwrap()
                .file_id,
            456
        );
    }
    #[test]
    fn set_active_inherits_and_preserves_local_choices() {
        let mut text = String::new();
        for (go, tr, parent, active) in [
            (1, 2, 0, 0),
            (3, 4, 2, 1),
            (5, 6, 4, 0),
            (7, 8, 6, 1),
            (9, 10, 0, 1),
        ] {
            text += &object(go, tr, active, "");
            text += &transform(
                tr,
                go,
                parent,
                4,
                "Transform",
                "{x: 0, y: 0, z: 0}",
                "{x: 1, y: 1, z: 1}",
                "",
            );
        }
        let mut g = graph(&text).unwrap();
        g.set_active(3, true).unwrap();
        assert!(!g.nodes[1].active_in_hierarchy);
        g.set_active(1, true).unwrap();
        assert!(g.nodes[1].active_in_hierarchy);
        assert!(!g.nodes[2].active_in_hierarchy);
        assert!(!g.nodes[3].active_in_hierarchy);
        g.set_active(5, true).unwrap();
        assert!(g.nodes[3].active_in_hierarchy);
        g.set_active(1, false).unwrap();
        assert!(g.nodes[1].active_self && g.nodes[2].active_self && g.nodes[3].active_self);
        assert!(!g.nodes[3].active_in_hierarchy);
        assert!(g.nodes[4].active_in_hierarchy);
        g.set_active(1, true).unwrap();
        assert!(g.nodes[3].active_in_hierarchy);
    }

    #[test]
    fn set_active_rejects_cycle_in_parent_ancestry_without_changes() {
        let text = object(1, 2, 1, "")
            + &transform(
                2,
                1,
                0,
                4,
                "Transform",
                "{x: 0, y: 0, z: 0}",
                "{x: 1, y: 1, z: 1}",
                "",
            )
            + &object(3, 4, 1, "")
            + &transform(
                4,
                3,
                2,
                4,
                "Transform",
                "{x: 0, y: 0, z: 0}",
                "{x: 1, y: 1, z: 1}",
                "",
            );
        let mut g = graph(&text).unwrap();
        g.nodes[0].parent = Some(4);
        let active_before: Vec<_> = g
            .nodes
            .iter()
            .map(|node| (node.active_self, node.active_in_hierarchy))
            .collect();

        assert!(g.set_active(1, false).unwrap_err().contains("cycle"));
        assert_eq!(
            g.nodes
                .iter()
                .map(|node| (node.active_self, node.active_in_hierarchy))
                .collect::<Vec<_>>(),
            active_before
        );
    }

    #[test]
    fn set_active_reports_errors_without_changes() {
        let mut text = object(1, 2, 1, "");
        text += &transform(
            2,
            1,
            0,
            4,
            "Transform",
            "{x: 0, y: 0, z: 0}",
            "{x: 1, y: 1, z: 1}",
            "",
        );
        let mut g = graph(&text).unwrap();
        assert!(g.set_active(99, false).unwrap_err().contains("99"));
        assert!(g.nodes[0].active_self && g.nodes[0].active_in_hierarchy);
        g.nodes[0].parent = Some(99);
        assert!(
            g.set_active(1, false)
                .unwrap_err()
                .contains("dangling parent")
        );
        assert!(g.nodes[0].active_self && g.nodes[0].active_in_hierarchy);
        g.nodes[0].parent = Some(2);
        assert!(g.set_active(1, false).unwrap_err().contains("cycle"));
        assert!(g.nodes[0].active_self && g.nodes[0].active_in_hierarchy);
    }

    #[test]
    fn rejects_duplicate_component_links() {
        let links = "  - component: {fileID: 30}\n".repeat(2);
        let input = object(1, 10, 1, &links)
            + &transform(
                10,
                1,
                0,
                4,
                "Transform",
                "{x: 0, y: 0, z: 0}",
                "{x: 1, y: 1, z: 1}",
                "",
            )
            + "--- !u!20 &30\nCamera:\n  m_GameObject: {fileID: 1}\n";
        assert_eq!(
            graph(&input).unwrap_err(),
            "GameObject 1 has duplicate component 30"
        );
    }

    #[test]
    fn rejects_dangling_and_cycles() {
        let o = object(1, 2, 1, "");
        let t = |parent| {
            transform(
                2,
                1,
                parent,
                4,
                "Transform",
                "{x: 0, y: 0, z: 0}",
                "{x: 1, y: 1, z: 1}",
                "",
            )
        };
        assert!(
            graph(&(o.clone() + &t(99)))
                .unwrap_err()
                .contains("dangling parent")
        );
        assert!(graph(&(o + &t(2))).unwrap_err().contains("cycle"));
        assert!(
            graph(&object(1, 2, 1, ""))
                .unwrap_err()
                .contains("no transform")
        );
    }
    #[test]
    fn camera_clip_ranges_depend_on_projection() {
        let mut text = object(1, 2, 1, "  - component: {fileID: 5}\n");
        text += &transform(
            2,
            1,
            0,
            4,
            "Transform",
            "{x: 0, y: 0, z: 0}",
            "{x: 1, y: 1, z: 1}",
            "",
        );
        text += "--- !u!20 &5\nCamera:\n  m_GameObject: {fileID: 1}\n  m_Enabled: 1\n  orthographic: PROJECTION\n  orthographic size: 240\n  field of view: 60\n  near clip plane: NEAR\n  far clip plane: FAR\n  m_Depth: 0\n  m_CullingMask: {m_Bits: 32}\n  m_ClearFlags: 2\n  m_BackGroundColor: {r: 0, g: 0, b: 0, a: 1}\n";
        for (orthographic, near, far, valid) in [
            (1, "-300", "1100", true),
            (1, "0", "1", true),
            (1, "-2", "-1", true),
            (1, "1", "1", false),
            (1, "2", "1", false),
            (0, "-1", "1", false),
            (0, "0", "1", false),
            (0, "0.1", "1", true),
            (0, "1", "1", false),
            (1, ".inf", "1", false),
        ] {
            let input = text
                .replace("PROJECTION", &orthographic.to_string())
                .replace("NEAR", near)
                .replace("FAR", far);
            let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
            assert_eq!(
                SceneGraph::from_scene(&scene)
                    .unwrap()
                    .cameras(&scene)
                    .is_ok(),
                valid,
                "{orthographic} {near} {far}"
            );
        }
    }

    #[test]
    fn original_loading_camera_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let path = root.join("Assets/_Scenes/ksploading.unity");
        let Ok(input) = std::fs::read_to_string(&path) else {
            return;
        };
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let cameras = SceneGraph::from_scene(&scene)
            .unwrap()
            .cameras(&scene)
            .unwrap();
        let camera = cameras
            .iter()
            .find(|camera| camera.component_id == 72)
            .unwrap();
        assert!(camera.orthographic);
        assert_eq!(
            (camera.near, camera.far, camera.orthographic_size),
            (-300.0, 1100.0, 240.0)
        );
    }

    #[test]
    fn original_menu_hierarchy_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let path = root.join("Assets/_Scenes/kspMainMenu.unity");
        let Ok(input) = std::fs::read_to_string(&path) else {
            return;
        };
        let scene = Scene::from_documents(unity::parse(&input).unwrap()).unwrap();
        let graph = SceneGraph::from_scene(&scene).unwrap();
        assert!(
            graph
                .nodes
                .iter()
                .any(|node| node.game_object_id == 176 && node.name == "MainMenu")
        );
        let cameras = graph.cameras(&scene).unwrap();
        assert_eq!(cameras.len(), 4);
        let camera = cameras
            .iter()
            .find(|camera| camera.component_id == 1787)
            .unwrap();
        assert!(camera.orthographic && camera.enabled && camera.active_in_hierarchy);
        assert_eq!(camera.culling_mask, 32);
        assert_eq!(camera.depth, 11.0);
        assert!(
            !cameras
                .iter()
                .find(|camera| camera.component_id == 1785)
                .unwrap()
                .active_in_hierarchy
        );
    }

    #[test]
    fn rotation_and_nonuniform_scale_preserve_shear() {
        let q = [
            0.0,
            0.0,
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
        ];
        let m = multiply(
            matrix([0.0; 3], [0.0, 0.0, 0.0, 1.0], [2.0, 1.0, 1.0]),
            matrix([1.0, 0.0, 0.0], q, [1.0; 3]),
        );
        assert!((m[0][3] - 2.0).abs() < 1e-12);
        assert!((m[0][1] + 2.0).abs() < 1e-12);
        assert!((m[1][0] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn unity_quaternion_axes_preserve_xyz_rotation_signs() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let cases = [
            ([half, 0.0, 0.0, half], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            ([0.0, half, 0.0, half], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            ([0.0, 0.0, half, half], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ];
        for (rotation, input, expected) in cases {
            let m = matrix([0.0; 3], rotation, [1.0; 3]);
            let actual = std::array::from_fn::<_, 3, _>(|row| {
                (0..3)
                    .map(|column| m[row][column] * input[column])
                    .sum::<f64>()
            });
            for axis in 0..3 {
                assert!((actual[axis] - expected[axis]).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn world_matrix_applies_parent_rotation_and_scale_to_local_position() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let mut text = object(1, 2, 1, "")
            + &transform(
                2,
                1,
                0,
                4,
                "Transform",
                "{x: 10, y: 20, z: 30}",
                "{x: 2, y: 3, z: 4}",
                "",
            );
        text = text.replace(
            "m_LocalRotation: {x: 0, y: 0, z: 0, w: 1}",
            &format!("m_LocalRotation: {{x: 0, y: {half}, z: 0, w: {half}}}"),
        );
        text += &object(3, 4, 1, "");
        text += &transform(
            4,
            3,
            2,
            4,
            "Transform",
            "{x: 1, y: 2, z: 3}",
            "{x: 1, y: 1, z: 1}",
            "",
        );

        let graph = graph(&text).unwrap();
        let child = graph
            .nodes
            .iter()
            .find(|node| node.transform_id == 4)
            .unwrap();
        let world_position = std::array::from_fn::<_, 3, _>(|axis| child.world_matrix[axis][3]);
        for (actual, expected) in world_position.into_iter().zip([22.0, 26.0, 28.0]) {
            assert!((actual - expected).abs() < 1e-12);
        }
    }
}
