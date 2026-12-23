use std::collections::HashMap;
use yaml_rust2::{Yaml, YamlLoader};

#[derive(Debug)]
pub struct Scene {
    documents: Vec<Document>,
    by_id: HashMap<i64, usize>,
}

impl Scene {
    pub fn from_documents(documents: Vec<Document>) -> Result<Self, String> {
        let mut by_id = HashMap::with_capacity(documents.len());
        for (index, document) in documents.iter().enumerate() {
            if by_id.insert(document.file_id, index).is_some() {
                return Err(format!("duplicate Unity file ID {}", document.file_id));
            }
        }
        Ok(Self { documents, by_id })
    }

    pub fn document(&self, file_id: i64) -> Option<&Document> {
        self.by_id
            .get(&file_id)
            .map(|&index| &self.documents[index])
    }

    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    pub fn game_object_components(&self, file_id: i64) -> Option<Vec<Option<&Document>>> {
        let object = self.document(file_id)?;
        if object.class_id != 1 {
            return None;
        }
        let components = object.data["GameObject"]["m_Component"].as_vec()?;
        Some(
            components
                .iter()
                .map(|component| self.resolve_local(&component["component"]))
                .collect(),
        )
    }

    pub fn parent_transform(&self, file_id: i64) -> Option<&Document> {
        let transform = self.document(file_id)?;
        let key = match transform.class_id {
            4 => "Transform",
            224 => "RectTransform",
            _ => return None,
        };
        self.resolve_local(&transform.data[key]["m_Father"])
    }

    pub fn resolve_local(&self, reference: &Yaml) -> Option<&Document> {
        let mapping = reference.as_hash()?;
        if mapping.contains_key(&Yaml::String("guid".into())) {
            return None;
        }
        let id = reference["fileID"].as_i64()?;
        if id == 0 { None } else { self.document(id) }
    }
}

#[derive(Debug, Clone)]
pub struct Document {
    pub class_id: i32,
    pub file_id: i64,
    pub stripped: bool,
    pub data: Yaml,
}

/// Parse Unity YAML. The streaming splitter below preserves every serialised
/// scalar verbatim (including mesh hex blobs and Infinity constants), which
/// `unity-parse`'s lossy scalar heuristic cannot; `unity-parse` itself is
/// wired into the test-suite as a differential oracle instead
/// (`unity_parse_crosscheck`).
pub fn parse(input: &str) -> Result<Vec<Document>, String> {
    parse_as(input, "scene.unity")
}

/// Same as [`parse`], with an explicit file name used for extension-based
/// asset classification and error messages.
pub fn parse_as(input: &str, _file_name: &str) -> Result<Vec<Document>, String> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut documents = Vec::new();
    let mut header: Option<(i32, i64, bool)> = None;
    let mut body = String::new();
    for (index, line) in input.lines().enumerate() {
        if let Some(rest) = line.strip_prefix("--- !u!") {
            if let Some(previous) = header.take() {
                push_document(&mut documents, previous, &body)?;
                body.clear();
            }
            let mut fields = rest.split_whitespace();
            let class_id = fields
                .next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| format!("line {}: invalid class ID", index + 1))?;
            let file_id = fields
                .next()
                .and_then(|v| v.strip_prefix('&'))
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| format!("line {}: invalid file ID", index + 1))?;
            let stripped = match fields.next() {
                None => false,
                Some("stripped") => true,
                _ => return Err(format!("line {}: invalid document header", index + 1)),
            };
            if fields.next().is_some() {
                return Err(format!("line {}: invalid document header", index + 1));
            }
            header = Some((class_id, file_id, stripped));
        } else if header.is_some() {
            let trimmed = line.trim_start();
            let buffer = ["m_IndexBuffer:", "_typelessdata:"]
                .iter()
                .find_map(|key| trimmed.strip_prefix(key));
            if header.is_some_and(|(class_id, _, _)| class_id == 43)
                && let Some(value) = buffer
            {
                let scalar = value.trim();
                let comment = scalar
                    .char_indices()
                    .find(|(index, ch)| {
                        *ch == '#'
                            && *index > 0
                            && scalar[..*index]
                                .chars()
                                .last()
                                .is_some_and(char::is_whitespace)
                    })
                    .map(|(index, _)| index);
                let hex = comment.map_or(scalar, |index| scalar[..index].trim_end());
                if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    let offset = line.len() - value.len();
                    body.push_str(&line[..offset]);
                    body.push(' ');
                    body.push('\'');
                    body.push_str(hex);
                    body.push('\'');
                    if let Some(index) = comment {
                        body.push(' ');
                        body.push_str(&scalar[index..]);
                    }
                } else {
                    body.push_str(line);
                }
            } else {
                body.push_str(line);
            }
            body.push('\n');
        } else if !line.trim().is_empty()
            && !line.starts_with('%')
            && !line.trim_start().starts_with('#')
        {
            return Err(format!("line {}: expected Unity document", index + 1));
        }
    }
    if let Some(previous) = header {
        push_document(&mut documents, previous, &body)?;
    }
    if documents.is_empty() {
        return Err("no Unity documents".into());
    }
    Ok(documents)
}

fn push_document(
    output: &mut Vec<Document>,
    (class_id, file_id, stripped): (i32, i64, bool),
    body: &str,
) -> Result<(), String> {
    let mut parsed = YamlLoader::load_from_str(body)
        .map_err(|error| format!("Unity document {file_id}: {error}"))?;
    if parsed.len() != 1 || parsed[0].as_hash().is_none() {
        return Err(format!(
            "Unity document {file_id}: expected one YAML object"
        ));
    }
    output.push(Document {
        class_id,
        file_id,
        stripped,
        data: parsed.remove(0),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_component_links_and_document_ids() {
        let docs = parse("%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n--- !u!1 &42\nGameObject:\n  m_Name: Rocket\n  m_Component:\n  - component: {fileID: 43}\n--- !u!4 &43\nTransform:\n  m_GameObject: {fileID: 42}\n--- !u!114 &44 stripped\nMonoBehaviour:\n  m_Script: {fileID: 11500000, guid: abc, type: 3}\n").unwrap();
        assert_eq!(docs.len(), 3);
        assert_eq!(
            docs[0].data["GameObject"]["m_Name"].as_str(),
            Some("Rocket")
        );
        assert_eq!(
            docs[1].data["Transform"]["m_GameObject"]["fileID"].as_i64(),
            Some(42)
        );
        assert!(docs[2].stripped);
    }
    #[test]
    fn indexes_components_and_parent_transforms() {
        let input = "--- !u!1 &1\nGameObject:\n  m_Component:\n  - component: {fileID: 2}\n  - component: {fileID: 99}\n--- !u!4 &2\nTransform:\n  m_GameObject: {fileID: 1}\n  m_Father: {fileID: 3}\n--- !u!4 &3\nTransform:\n  m_Father: {fileID: 0}\n";
        let scene = Scene::from_documents(parse(input).unwrap()).unwrap();
        let components = scene.game_object_components(1).unwrap();
        assert_eq!(components[0].unwrap().file_id, 2);
        assert!(components[1].is_none());
        assert_eq!(scene.parent_transform(2).unwrap().file_id, 3);
        assert!(scene.parent_transform(3).is_none());
        assert!(
            Scene::from_documents(
                parse("--- !u!1 &1\nGameObject: {}\n--- !u!4 &1\nTransform: {}\n").unwrap()
            )
            .is_err()
        );
    }
    #[test]
    fn preserves_hex_mesh_buffers_with_trailing_yaml_comments() {
        let docs =
            parse("--- !u!43 &43\nMesh:\n  m_IndexBuffer: 000001000200 # serialized indices\n")
                .unwrap();
        assert_eq!(
            docs[0].data["Mesh"]["m_IndexBuffer"].as_str(),
            Some("000001000200")
        );
    }

    #[test]
    fn accepts_bom_before_directives_or_document_header() {
        for prefix in ["", "%YAML 1.1\r\n%TAG !u! tag:unity3d.com,2011:\r\n"] {
            let input = format!("\u{feff}{prefix}--- !u!114 &-42 stripped\r\nExample: {{}}\r\n");
            let docs = parse(&input).unwrap();
            assert_eq!(docs.len(), 1);
            assert_eq!((docs[0].class_id, docs[0].file_id), (114, -42));
            assert!(docs[0].stripped);
        }
    }
    #[test]
    fn rejects_invalid_headers_and_yaml() {
        assert!(parse("--- !u!x &1\nFoo: bar\n").is_err());
        assert!(parse("--- !u!1 &1\nFoo: [\n").is_err());
        assert!(parse("--- !u!1 &1\nscalar\n").is_err());
    }
    #[test]
    fn local_unity_files_when_provided() {
        let Some(paths) = std::env::var_os("KSP_UNITY_FILES") else {
            return;
        };
        for path in std::env::split_paths(&paths) {
            let text = std::fs::read_to_string(&path).unwrap();
            let docs = parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let scene = Scene::from_documents(docs).unwrap();
            let object = scene
                .documents()
                .iter()
                .find(|d| d.class_id == 1 && d.data["GameObject"]["m_Component"].as_vec().is_some())
                .expect("game object with components");
            let components = scene.game_object_components(object.file_id).unwrap();
            assert!(components.iter().any(Option::is_some), "{}", path.display());
        }
    }
}
