//! Lossless (at the YAML value level) inventory of Unity UI components.
//!
//! All MonoBehaviours are included: script GUIDs alone cannot reliably distinguish
//! UI scripts from user scripts without an external script database. This avoids
//! silently dropping custom UI components. No layout or prefab expansion is done.

use crate::unity::Scene;
use std::collections::HashMap;
use yaml_rust2::Yaml;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentKind {
    Canvas,
    RectTransform,
    CanvasRenderer,
    Image,
    RawImage,
    Button,
    Text,
    MonoBehaviour,
}

/// A serialized reference, including null and external references.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    /// YAML path relative to the component, with sequence indices in brackets.
    pub path: String,
    pub file_id: i64,
    pub guid: Option<String>,
    pub asset_type: Option<i64>,
    /// Original mapping, including any unknown reference fields.
    pub raw: Yaml,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub component_id: i64,
    pub field: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct Component {
    pub kind: ComponentKind,
    pub class_id: i32,
    pub file_id: i64,
    pub stripped: bool,
    /// Missing, malformed and null references remain distinguishable in `raw`.
    pub game_object: Option<Reference>,
    /// Serialized m_Enabled; None means absent or invalid, not enabled by default.
    /// RectTransform and CanvasRenderer do not have a component enabled flag.
    pub enabled: Option<bool>,
    /// All reference mappings recursively found in the component, including nulls.
    pub references: Vec<Reference>,
    /// Original parsed document, including its Unity class mapping.
    pub raw: Yaml,
}

impl Component {
    /// Resolve a serialized UI font, following at most one TMP font asset.
    pub fn font_path<'a>(
        &self,
        index: &'a crate::guid::GuidIndex,
    ) -> Result<&'a std::path::Path, String> {
        let reference = self
            .references
            .iter()
            .find(|r| {
                r.file_id != 0 && matches!(r.path.as_str(), "m_FontData.m_Font" | "m_fontAsset")
            })
            .ok_or_else(|| {
                format!(
                    "component {}: missing, null or invalid m_FontData.m_Font or m_fontAsset",
                    self.file_id
                )
            })?;
        let resolve = |guid: &str| {
            let path = index
                .resolve(guid)
                .ok_or_else(|| format!("unresolved or invalid font GUID {guid}"))?;
            if !path.is_file() {
                return Err(format!("missing font file: {}", path.display()));
            }
            Ok(path)
        };
        let guid = reference
            .guid
            .as_deref()
            .ok_or_else(|| format!("{}: missing or invalid GUID", reference.path))?;
        let mut path = resolve(guid)?;
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("asset"))
        {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let scene = crate::unity::parse(&text)
                .and_then(Scene::from_documents)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let id = reference.file_id;
            let doc = scene
                .document(id)
                .filter(|doc| doc.class_id == 114)
                .ok_or_else(|| {
                    format!("{}: missing TMP MonoBehaviour fileID {id}", path.display())
                })?;
            let data = &doc.data["MonoBehaviour"];
            let source = &data["m_SourceFontFile"];
            let source_guid = source["fileID"]
                .as_i64()
                .filter(|&id| id != 0)
                .and_then(|_| source["guid"].as_str())
                .or_else(|| data["m_SourceFontFileGUID"].as_str())
                .ok_or_else(|| {
                    format!("{} fileID {id}: missing or invalid m_SourceFontFile or m_SourceFontFileGUID", path.display())
                })?;
            path = resolve(source_guid)?;
        }
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
        {
            return Err(format!("expected a TTF or OTF font: {}", path.display()));
        }
        Ok(path)
    }
}

#[derive(Debug, Default)]
pub struct UiComponents {
    pub components: Vec<Component>,
    pub diagnostics: Vec<Diagnostic>,
}

fn collect_references(
    value: &Yaml,
    path: &str,
    output: &mut Vec<Reference>,
    diagnostic: &mut impl FnMut(&str, &str),
) {
    if let Some(map) = value.as_hash() {
        if let Some(file_id) = value["fileID"].as_i64() {
            output.push(Reference {
                path: path.to_owned(),
                file_id,
                guid: value["guid"].as_str().map(str::to_owned),
                asset_type: value["type"].as_i64(),
                raw: value.clone(),
            });
        }
        for (key, child) in map {
            if let Some(key) = key.as_str() {
                let child_path = if path.is_empty() {
                    key.to_owned()
                } else {
                    format!("{path}.{key}")
                };
                if key == "fileID" && child.as_i64().is_none() {
                    diagnostic(&child_path, "expected a signed 64-bit integer");
                }
                collect_references(child, &child_path, output, diagnostic);
            }
        }
    } else if let Some(items) = value.as_vec() {
        for (index, child) in items.iter().enumerate() {
            collect_references(child, &format!("{path}[{index}]"), output, diagnostic);
        }
    }
}

impl UiComponents {
    /// Extract components directly from serialized documents, including orphans and
    /// stripped prefab documents. Diagnostics never prevent other components loading.
    pub fn from_scene(scene: &Scene) -> Self {
        let mut result = Self::default();
        for doc in scene.documents() {
            let (kind, key) = match doc.class_id {
                223 => (ComponentKind::Canvas, "Canvas"),
                224 => (ComponentKind::RectTransform, "RectTransform"),
                222 => (ComponentKind::CanvasRenderer, "CanvasRenderer"),
                114 => (ComponentKind::MonoBehaviour, "MonoBehaviour"),
                _ => continue,
            };
            let data = &doc.data[key];
            let kind = if doc.class_id == 114 {
                let script = &data["m_Script"];
                match (script["guid"].as_str(), script["fileID"].as_i64()) {
                    (Some("d3e719b59ab71ba3f6b398058c866280"), Some(-765806418)) => {
                        ComponentKind::Image
                    }
                    (Some("d3e719b59ab71ba3f6b398058c866280"), Some(-98529514)) => {
                        ComponentKind::RawImage
                    }
                    (Some("d3e719b59ab71ba3f6b398058c866280"), Some(1392445389)) => {
                        ComponentKind::Button
                    }
                    (
                        Some("d3e719b59ab71ba3f6b398058c866280"),
                        Some(708705254 | 1980459831 | 1301386320),
                    ) => ComponentKind::Text,
                    (guid, _) => match guid {
                        Some("fe87c0e1cc204ed48ad3b37840f39efc") => ComponentKind::Image,
                        Some("0b2f6d8a4c4a0f74a9d2b23f09003e34") => ComponentKind::RawImage,
                        Some("4e29b1a8efbd4b44bb3f3716e73f07ff") => ComponentKind::Button,
                        // KSP's 3D button (TextProButton3D)
                        Some("961daef4ca694f094c5139b92f869edb") => ComponentKind::Button,
                        Some(
                            // Unity Text, TMP_Text (UGUI), TextMeshPro (3D),
                            // TextMeshProUGUI
                            "5f7201a12d95ffc409449d95f23cf332"
                            | "f4688fdb7df04437aeb418b961361dc5"
                            | "6b73cf5b252fff5c70539651283ec326"
                            | "3bcfafd99121172ca4330fa9cfc78cec",
                        ) => ComponentKind::Text,
                        _ if !data["m_OnClick"].is_badvalue() => ComponentKind::Button,
                        _ if !data["m_Sprite"].is_badvalue() => ComponentKind::Image,
                        _ if !data["m_Texture"].is_badvalue()
                            && !data["m_UVRect"].is_badvalue() =>
                        {
                            ComponentKind::RawImage
                        }
                        _ if !data["m_Text"].is_badvalue() || !data["m_text"].is_badvalue() => {
                            ComponentKind::Text
                        }
                        _ => kind,
                    },
                }
            } else {
                kind
            };
            let mut diagnostic = |field: &str, message: &str| {
                result.diagnostics.push(Diagnostic {
                    component_id: doc.file_id,
                    field: field.to_owned(),
                    message: message.to_owned(),
                })
            };
            if data.as_hash().is_none() {
                diagnostic(key, "missing or invalid component mapping");
            }
            let mut references = Vec::new();
            collect_references(data, "", &mut references, &mut |field, message| {
                // Required references already have field-specific diagnostics below.
                if field != "m_GameObject.fileID"
                    && !(doc.class_id == 114 && field == "m_Script.fileID")
                {
                    diagnostic(field, message);
                }
            });
            let game_object = references
                .iter()
                .find(|r| r.path == "m_GameObject")
                .cloned();
            match &game_object {
                None => diagnostic("m_GameObject", "missing or invalid reference"),
                Some(r) if r.file_id == 0 => diagnostic("m_GameObject", "null reference"),
                Some(r)
                    if r.guid.is_none()
                        && scene.document(r.file_id).is_none_or(|d| d.class_id != 1) =>
                {
                    diagnostic("m_GameObject", "unresolved or non-GameObject reference");
                }
                _ => {}
            }
            let enabled = if doc.class_id == 223 || doc.class_id == 114 {
                match &data["m_Enabled"] {
                    Yaml::Boolean(value) => Some(*value),
                    Yaml::Integer(0) => Some(false),
                    Yaml::Integer(1) => Some(true),
                    _ => {
                        diagnostic("m_Enabled", "missing or invalid enabled state");
                        None
                    }
                }
            } else {
                None
            };
            let required: &[&str] = match kind {
                ComponentKind::RectTransform => &[
                    "m_Father",
                    "m_Children",
                    "m_AnchorMin",
                    "m_AnchorMax",
                    "m_AnchoredPosition",
                    "m_SizeDelta",
                    "m_Pivot",
                ],
                ComponentKind::Canvas => &["m_RenderMode"],
                ComponentKind::MonoBehaviour
                | ComponentKind::Image
                | ComponentKind::RawImage
                | ComponentKind::Button
                | ComponentKind::Text => &["m_Script"],
                ComponentKind::CanvasRenderer => &[],
            };
            for field in required {
                if matches!(data[*field], Yaml::BadValue | Yaml::Null) {
                    diagnostic(field, "missing value");
                }
            }
            if kind == ComponentKind::RectTransform {
                let father = &data["m_Father"];
                if !matches!(father, Yaml::BadValue | Yaml::Null) && father["fileID"].is_badvalue()
                {
                    diagnostic("m_Father.fileID", "missing reference ID");
                }
                match &data["m_Children"] {
                    Yaml::Array(children) => {
                        for (i, child) in children.iter().enumerate() {
                            if child["fileID"].is_badvalue() {
                                diagnostic(
                                    &format!("m_Children[{i}].fileID"),
                                    "missing reference ID",
                                );
                            } else if child["fileID"].as_i64() == Some(0) {
                                diagnostic(&format!("m_Children[{i}]"), "null reference");
                            }
                        }
                    }
                    Yaml::BadValue | Yaml::Null => {}
                    _ => diagnostic("m_Children", "expected a list of references"),
                }
            }
            if doc.class_id == 114 && !matches!(data["m_Script"], Yaml::BadValue | Yaml::Null) {
                match references.iter().find(|r| r.path == "m_Script") {
                    None => diagnostic("m_Script", "invalid reference"),
                    Some(r) if r.file_id == 0 => diagnostic("m_Script", "null reference"),
                    _ => {}
                }
            }
            result.components.push(Component {
                kind,
                class_id: doc.class_id,
                file_id: doc.file_id,
                stripped: doc.stripped,
                game_object,
                enabled,
                references,
                raw: doc.data.clone(),
            });
        }
        result
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectTransformLayout {
    pub anchor_min: [f64; 2],
    pub anchor_max: [f64; 2],
    pub anchored_position: [f64; 2],
    pub size_delta: [f64; 2],
    pub pivot: [f64; 2],
}

impl RectTransformLayout {
    pub fn from_yaml(data: &Yaml) -> Result<Self, String> {
        fn vector(data: &Yaml, name: &str) -> Result<[f64; 2], String> {
            let number = |axis: &str| {
                let value = &data[name][axis];
                value
                    .as_f64()
                    .or_else(|| value.as_i64().map(|n| n as f64))
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| format!("invalid {name}.{axis}"))
            };
            Ok([number("x")?, number("y")?])
        }
        Ok(Self {
            anchor_min: vector(data, "m_AnchorMin")?,
            anchor_max: vector(data, "m_AnchorMax")?,
            anchored_position: vector(data, "m_AnchoredPosition")?,
            size_delta: vector(data, "m_SizeDelta")?,
            pivot: vector(data, "m_Pivot")?,
        })
    }

    pub fn rect(self, parent: Rect) -> Rect {
        let mut result = Rect {
            min: [0.0; 2],
            max: [0.0; 2],
        };
        for axis in 0..2 {
            let extent = parent.max[axis] - parent.min[axis];
            let start = parent.min[axis] + extent * self.anchor_min[axis];
            let end = parent.min[axis] + extent * self.anchor_max[axis];
            let size = end - start + self.size_delta[axis];
            let offset_min =
                self.anchored_position[axis] - self.size_delta[axis] * self.pivot[axis];
            result.min[axis] = start + offset_min;
            result.max[axis] = result.min[axis] + size;
        }
        result
    }
}

/// A node in a layout graph. A null Unity parent fileID (0) means the viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectTransformNode {
    pub file_id: i64,
    pub parent_file_id: i64,
    pub layout: RectTransformLayout,
}

impl RectTransformNode {
    /// Parse a local RectTransform component; external parents cannot be resolved
    /// by this graph and are rejected rather than mistaken for local fileIDs.
    pub fn from_component(component: &Component) -> Result<Self, String> {
        if component.kind != ComponentKind::RectTransform {
            return Err("component is not a RectTransform".into());
        }
        let data = &component.raw["RectTransform"];
        let father = &data["m_Father"];
        let parent_file_id = father["fileID"].as_i64().ok_or("invalid m_Father.fileID")?;
        if !matches!(father["guid"], Yaml::BadValue | Yaml::Null) {
            return Err("external m_Father is not supported".into());
        }
        Ok(Self {
            file_id: component.file_id,
            parent_file_id,
            layout: RectTransformLayout::from_yaml(data)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    InvalidViewport,
    InvalidFileId,
    DuplicateFileId(i64),
    MissingParent { file_id: i64, parent_file_id: i64 },
    Cycle { file_id: i64 },
    InvalidRect { file_id: i64 },
}

/// Resolve an ordered graph, returning rectangles in the same order as `nodes`.
/// Parents may appear after children; siblings and separate roots retain input order.
/// Rectangles share viewport coordinates. Zero extents are valid; negative or
/// non-finite extents and non-finite coordinates are errors. Rotation, scale,
/// canvas scaling, and prefab expansion are intentionally not applied.
pub fn resolve_rect_transform_hierarchy(
    nodes: &[RectTransformNode],
    viewport: Rect,
) -> Result<Vec<Rect>, LayoutError> {
    fn valid(rect: Rect) -> bool {
        (0..2).all(|axis| {
            rect.min[axis].is_finite()
                && rect.max[axis].is_finite()
                && (rect.max[axis] - rect.min[axis]).is_finite()
                && rect.max[axis] >= rect.min[axis]
        })
    }
    if !valid(viewport) {
        return Err(LayoutError::InvalidViewport);
    }
    let mut indices = HashMap::with_capacity(nodes.len());
    for (index, node) in nodes.iter().enumerate() {
        if node.file_id == 0 {
            return Err(LayoutError::InvalidFileId);
        }
        if indices.insert(node.file_id, index).is_some() {
            return Err(LayoutError::DuplicateFileId(node.file_id));
        }
    }
    let mut rects = vec![None; nodes.len()];
    let mut visiting = vec![false; nodes.len()];
    let mut path = Vec::new();
    for start in 0..nodes.len() {
        let mut current = start;
        while rects[current].is_none() {
            if visiting[current] {
                return Err(LayoutError::Cycle {
                    file_id: nodes[current].file_id,
                });
            }
            visiting[current] = true;
            path.push(current);
            let node = &nodes[current];
            if node.parent_file_id == 0 {
                break;
            }
            current = *indices
                .get(&node.parent_file_id)
                .ok_or(LayoutError::MissingParent {
                    file_id: node.file_id,
                    parent_file_id: node.parent_file_id,
                })?;
        }
        while let Some(index) = path.pop() {
            let node = &nodes[index];
            let parent = if node.parent_file_id == 0 {
                viewport
            } else {
                rects[indices[&node.parent_file_id]].expect("parent resolved first")
            };
            let rect = node.layout.rect(parent);
            if !valid(rect) {
                return Err(LayoutError::InvalidRect {
                    file_id: node.file_id,
                });
            }
            rects[index] = Some(rect);
            visiting[index] = false;
        }
    }
    Ok(rects
        .into_iter()
        .map(|rect| rect.expect("all nodes resolved"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unity;

    fn font_component(fields: &str) -> Component {
        let yaml = format!("--- !u!114 &1\nMonoBehaviour:\n  {fields}\n");
        let scene = Scene::from_documents(unity::parse(&yaml).unwrap()).unwrap();
        UiComponents::from_scene(&scene).components.remove(0)
    }

    #[test]
    fn font_path_rejects_invalid_references() {
        let index = crate::guid::GuidIndex::default();
        for fields in [
            "m_Other: {fileID: 1}",
            "m_fontAsset: {fileID: 0, guid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}",
            "m_fontAsset: {fileID: bad}",
            "m_fontAsset: {fileID: 1}",
            "m_fontAsset: {fileID: 1, guid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}",
        ] {
            assert!(font_component(fields).font_path(&index).is_err());
        }
    }

    #[test]
    fn font_path_resolves_direct_and_exact_tmp_sources() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("ui-font-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let ttf = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let otf = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let tmp = "cccccccccccccccccccccccccccccccc";
        for (name, guid) in [("one.TTF", ttf), ("two.otf", otf), ("atlas.asset", tmp)] {
            fs::write(root.join(format!("{name}.meta")), format!("guid: {guid}")).unwrap();
            fs::write(root.join(name), []).unwrap();
        }
        let asset = root.join("atlas.asset");
        fs::write(
            &asset,
            format!(
                "--- !u!114 &2\nMonoBehaviour:\n  m_SourceFontFile: {{fileID: 1, guid: {ttf}}}\n\
                 --- !u!114 &3\nMonoBehaviour:\n  m_SourceFontFile: {{fileID: 0}}\n  m_SourceFontFileGUID: {otf}\n\
                 --- !u!114 &4\nMonoBehaviour: {{}}\n"
            ),
        )
        .unwrap();
        let index = crate::guid::GuidIndex::scan(&root).unwrap();
        let direct = font_component(&format!(
            "m_FontData:\n    m_Font: {{fileID: 1, guid: {ttf}}}"
        ));
        let via_tmp = |id| {
            font_component(&format!("m_fontAsset: {{fileID: {id}, guid: {tmp}}}")).font_path(&index)
        };
        assert_eq!(direct.font_path(&index).unwrap(), root.join("one.TTF"));
        assert_eq!(via_tmp(2).unwrap(), root.join("one.TTF"));
        assert_eq!(via_tmp(3).unwrap(), root.join("two.otf"));
        assert!(via_tmp(4).unwrap_err().contains("m_SourceFontFile"));
        assert!(via_tmp(5).unwrap_err().contains("fileID 5"));
        fs::remove_file(root.join("one.TTF")).unwrap();
        assert!(via_tmp(2).unwrap_err().contains("missing"));
        fs::write(asset, "invalid YAML asset").unwrap();
        assert!(via_tmp(3).unwrap_err().contains("atlas.asset"));
        fs::remove_dir_all(root).unwrap();
    }

    fn node(file_id: i64, parent_file_id: i64, size_delta: [f64; 2]) -> RectTransformNode {
        RectTransformNode {
            file_id,
            parent_file_id,
            layout: RectTransformLayout {
                anchor_min: [0.0, 0.0],
                anchor_max: [1.0, 1.0],
                anchored_position: [0.0, 0.0],
                size_delta,
                pivot: [0.5, 0.5],
            },
        }
    }

    #[test]
    fn hierarchy_resolves_out_of_order_and_preserves_input_order() {
        let viewport = Rect {
            min: [10.0, 20.0],
            max: [210.0, 120.0],
        };
        let nodes = [
            node(3, 2, [-20.0, -10.0]),
            node(4, 1, [0.0, 0.0]),
            node(2, 1, [-40.0, -20.0]),
            node(1, 0, [0.0, 0.0]),
            node(5, 0, [0.0, 0.0]),
        ];
        assert_eq!(
            resolve_rect_transform_hierarchy(&nodes, viewport).unwrap(),
            vec![
                Rect {
                    min: [40.0, 35.0],
                    max: [180.0, 105.0]
                },
                viewport,
                Rect {
                    min: [30.0, 30.0],
                    max: [190.0, 110.0]
                },
                viewport,
                viewport,
            ]
        );
    }

    #[test]
    fn hierarchy_reports_invalid_graphs_and_rectangles() {
        let viewport = Rect {
            min: [0.0, 0.0],
            max: [100.0, 100.0],
        };
        assert_eq!(
            resolve_rect_transform_hierarchy(&[node(1, 9, [0.0; 2])], viewport),
            Err(LayoutError::MissingParent {
                file_id: 1,
                parent_file_id: 9
            })
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(
                &[node(1, 2, [0.0; 2]), node(2, 1, [0.0; 2])],
                viewport
            ),
            Err(LayoutError::Cycle { file_id: 1 })
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(&[node(1, 1, [0.0; 2])], viewport),
            Err(LayoutError::Cycle { file_id: 1 })
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(
                &[node(1, 0, [0.0; 2]), node(1, 0, [0.0; 2])],
                viewport
            ),
            Err(LayoutError::DuplicateFileId(1))
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(&[node(0, 0, [0.0; 2])], viewport),
            Err(LayoutError::InvalidFileId)
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(
                &[],
                Rect {
                    min: [0.0; 2],
                    max: [-1.0, 0.0]
                }
            ),
            Err(LayoutError::InvalidViewport)
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(
                &[],
                Rect {
                    min: [0.0; 2],
                    max: [f64::INFINITY, 0.0]
                }
            ),
            Err(LayoutError::InvalidViewport)
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(&[node(1, 0, [-101.0, 0.0])], viewport),
            Err(LayoutError::InvalidRect { file_id: 1 })
        );
        assert_eq!(
            resolve_rect_transform_hierarchy(&[node(1, 0, [f64::NAN, 0.0])], viewport),
            Err(LayoutError::InvalidRect { file_id: 1 })
        );
        assert!(resolve_rect_transform_hierarchy(&[node(1, 0, [-100.0, 0.0])], viewport).is_ok());
    }

    #[test]
    fn full_stretch_preserves_fractional_parent_origin() {
        let parent = Rect {
            min: [0.1, 0.2],
            max: [1920.1, 1080.2],
        };
        let layout = node(1, 0, [0.0; 2]).layout;
        assert_eq!(layout.rect(parent), parent);
    }

    #[test]
    fn layout_resolves_stretch_and_pivot() {
        let transform = RectTransformLayout {
            anchor_min: [0.0, 0.0],
            anchor_max: [1.0, 1.0],
            anchored_position: [10.0, -5.0],
            size_delta: [-20.0, -10.0],
            pivot: [0.5, 0.5],
        };
        assert_eq!(
            transform.rect(Rect {
                min: [0.0, 0.0],
                max: [200.0, 100.0]
            }),
            Rect {
                min: [20.0, 0.0],
                max: [200.0, 90.0]
            }
        );
    }

    #[test]
    fn real_scene_when_provided() {
        let Some(path) = std::env::var_os("KSP_UI_TEST_SCENE") else {
            return;
        };
        let text = std::fs::read_to_string(path).unwrap();
        let scene = Scene::from_documents(unity::parse(&text).unwrap()).unwrap();
        let ui = UiComponents::from_scene(&scene);
        for class_id in [223, 224, 222, 114] {
            let expected = scene
                .documents()
                .iter()
                .filter(|d| d.class_id == class_id)
                .count();
            let actual = ui
                .components
                .iter()
                .filter(|c| c.class_id == class_id)
                .count();
            assert!(expected > 0, "no components of class {class_id}");
            assert_eq!(actual, expected);
        }
        for component in &ui.components {
            assert_eq!(
                component.raw,
                scene.document(component.file_id).unwrap().data
            );
        }
        println!(
            "UI components: {}, diagnostics: {}",
            ui.components.len(),
            ui.diagnostics.len()
        );
    }

    #[test]
    fn extracts_components_and_nested_references_without_names() {
        let source = "--- !u!1 &1\nGameObject: {}\n--- !u!223 &2\nCanvas:\n  m_GameObject: {fileID: 1}\n  m_Enabled: 0\n  m_RenderMode: 1\n  m_Camera: {fileID: 0}\n--- !u!224 &3\nRectTransform:\n  m_GameObject: {fileID: 1}\n  m_Father: {fileID: 0}\n  m_Children: [{fileID: 4}]\n  m_AnchorMin: {x: 0, y: 0}\n  m_AnchorMax: {x: 1, y: 1}\n  m_AnchoredPosition: {x: 0, y: 0}\n  m_SizeDelta: {x: 0, y: 0}\n  m_Pivot: {x: 0.5, y: 0.5}\n--- !u!222 &4\nCanvasRenderer:\n  m_GameObject: {fileID: 1}\n--- !u!114 &5\nMonoBehaviour:\n  m_GameObject: {fileID: 1}\n  m_Enabled: 1\n  m_Script: {fileID: 11500000, guid: abc, type: 3}\n  m_OnClick:\n    calls: [{target: {fileID: 42, guid: def, type: 2}}]\n";
        let scene = Scene::from_documents(unity::parse(source).unwrap()).unwrap();
        let ui = UiComponents::from_scene(&scene);
        assert_eq!(ui.components.len(), 4);
        assert!(ui.diagnostics.is_empty(), "{:?}", ui.diagnostics);
        let node = RectTransformNode::from_component(&ui.components[1]).unwrap();
        assert_eq!((node.file_id, node.parent_file_id), (3, 0));
        assert!(RectTransformNode::from_component(&ui.components[0]).is_err());
        assert_eq!(ui.components[0].enabled, Some(false));
        assert_eq!(ui.components[0].references[1].file_id, 0);
        assert_eq!(
            ui.components[1]
                .references
                .iter()
                .find(|r| r.path == "m_Children[0]")
                .unwrap()
                .file_id,
            4
        );
        let script = &ui.components[3];
        assert_eq!(script.enabled, Some(true));
        let target = script
            .references
            .iter()
            .find(|r| r.path == "m_OnClick.calls[0].target")
            .unwrap();
        assert_eq!(
            (target.file_id, target.guid.as_deref(), target.asset_type),
            (42, Some("def"), Some(2))
        );
        assert_eq!(script.raw, scene.document(5).unwrap().data);
    }

    #[test]
    fn reports_malformed_nested_ids_without_losing_other_references() {
        let source = "--- !u!1 &1
GameObject: {}
--- !u!222 &2
CanvasRenderer:
  m_GameObject: {fileID: 1}
  custom:
    - target: {fileID: invalid, fallback: {fileID: -7, extra: kept}}
    - target: {fileID: null}
    - target: {fileID: 0}
";
        let scene = Scene::from_documents(unity::parse(source).unwrap()).unwrap();
        let ui = UiComponents::from_scene(&scene);
        let component = &ui.components[0];
        assert_eq!(component.raw, scene.document(2).unwrap().data);
        assert_eq!(component.references.len(), 3);
        let fallback = &component.references[1];
        assert_eq!(fallback.path, "custom[0].target.fallback");
        assert_eq!(fallback.file_id, -7);
        assert_eq!(fallback.raw["extra"].as_str(), Some("kept"));
        assert_eq!(component.references[2].file_id, 0);
        assert_eq!(ui.diagnostics.len(), 2);
        for (index, diagnostic) in ui.diagnostics.iter().enumerate() {
            assert_eq!(diagnostic.component_id, 2);
            assert_eq!(diagnostic.field, format!("custom[{index}].target.fileID"));
        }
    }

    #[test]
    fn recognized_controls_report_broken_script_references() {
        let source = "--- !u!1 &1
GameObject: {}
--- !u!114 &2
MonoBehaviour:
  m_GameObject: {fileID: 1}
  m_Enabled: 1
  m_OnClick: {}
  m_Script: {fileID: 0}
--- !u!114 &3
MonoBehaviour:
  m_GameObject: {fileID: 1}
  m_Enabled: 1
  m_Sprite: {fileID: 0}
  m_Script: {fileID: invalid}
";
        let scene = Scene::from_documents(unity::parse(source).unwrap()).unwrap();
        let ui = UiComponents::from_scene(&scene);
        assert_eq!(ui.components[0].kind, ComponentKind::Button);
        assert_eq!(ui.components[1].kind, ComponentKind::Image);
        assert_eq!(ui.diagnostics.len(), 2);
        for (id, message) in [(2, "null reference"), (3, "invalid reference")] {
            assert!(
                ui.diagnostics.iter().any(|d| {
                    d.component_id == id && d.field == "m_Script" && d.message == message
                }),
                "{:?}",
                ui.diagnostics
            );
        }
    }

    #[test]
    fn reports_missing_invalid_and_stripped_values_without_dropping_documents() {
        let scene = Scene::from_documents(unity::parse("--- !u!114 &-9 stripped\nMonoBehaviour:\n  m_GameObject: {fileID: 999}\n  m_Enabled: 7\n  m_Script: {fileID: 0}\n--- !u!224 &10\nRectTransform: {}\n").unwrap()).unwrap();
        let ui = UiComponents::from_scene(&scene);
        assert_eq!(ui.components.len(), 2);
        assert!(ui.components[0].stripped);
        assert_eq!(ui.components[0].enabled, None);
        for field in ["m_GameObject", "m_Enabled", "m_Script"] {
            assert!(
                ui.diagnostics
                    .iter()
                    .any(|d| d.component_id == -9 && d.field == field)
            );
        }
        assert!(
            ui.diagnostics
                .iter()
                .any(|d| d.component_id == 10 && d.field == "m_AnchorMin")
        );
    }
}
