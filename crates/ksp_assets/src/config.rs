#[derive(Debug, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub entries: Vec<Entry>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Entry {
    Value { key: String, value: String },
    Node(Node),
}

pub fn parse(input: &str) -> Result<Node, String> {
    let mut stack = vec![Node {
        name: String::new(),
        entries: Vec::new(),
    }];
    let mut pending: Option<String> = None;
    for (index, raw) in input.lines().enumerate() {
        let mut quoted = false;
        let mut escaped = false;
        let mut comment = None;
        for (i, ch) in raw.char_indices() {
            if ch == '"' && !escaped {
                quoted = !quoted;
            }
            if !quoted
                && raw[i..].starts_with("//")
                && (i == 0 || raw[..i].ends_with(char::is_whitespace))
            {
                comment = Some(i);
                break;
            }
            escaped = ch == '\\' && !escaped;
        }
        let line = comment.map_or(raw, |index| &raw[..index]).trim();
        if line.is_empty() {
            continue;
        }
        if line == "{" {
            let name = pending
                .take()
                .ok_or_else(|| format!("line {}: missing node name", index + 1))?;
            stack.push(Node {
                name,
                entries: Vec::new(),
            });
        } else if line == "}" {
            if pending.is_some() || stack.len() == 1 {
                return Err(format!("line {}: unexpected closing brace", index + 1));
            }
            let node = stack.pop().unwrap();
            stack.last_mut().unwrap().entries.push(Entry::Node(node));
        } else if let Some((key, value)) = line.split_once('=') {
            if pending.is_some() || key.trim().is_empty() {
                return Err(format!("line {}: invalid value", index + 1));
            }
            stack.last_mut().unwrap().entries.push(Entry::Value {
                key: key.trim().into(),
                value: value.trim().into(),
            });
        } else if let Some(name) = line.strip_suffix('{') {
            if pending.is_some() || name.trim().is_empty() {
                return Err(format!("line {}: invalid node", index + 1));
            }
            stack.push(Node {
                name: name.trim().into(),
                entries: Vec::new(),
            });
        } else {
            if pending.replace(line.into()).is_some() {
                return Err(format!("line {}: expected opening brace", index + 1));
            }
        }
    }
    if pending.is_some() || stack.len() != 1 {
        return Err("unexpected end of config".into());
    }
    Ok(stack.pop().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_and_duplicate_values() {
        let root = parse("PART\n{\n name = engine\n MODULE {\n key = first\n key = second\n }\n}")
            .unwrap();
        let Entry::Node(part) = &root.entries[0] else {
            panic!()
        };
        let Entry::Node(module) = &part.entries[1] else {
            panic!()
        };
        assert_eq!(module.entries.len(), 2);
    }
    #[test]
    fn preserves_urls_and_strips_comments() {
        let root = parse("url = https://example.invalid/path // comment\n").unwrap();
        assert_eq!(
            root.entries[0],
            Entry::Value {
                key: "url".into(),
                value: "https://example.invalid/path".into()
            }
        );
    }
    #[test]
    fn preserves_quoted_comment_markers_and_escaped_quotes() {
        let root =
            parse("description = \"look // here\" // real comment\nname = \"a \\\" // b\"\n")
                .unwrap();
        assert_eq!(
            root.entries[0],
            Entry::Value {
                key: "description".into(),
                value: "\"look // here\"".into()
            }
        );
        assert_eq!(
            root.entries[1],
            Entry::Value {
                key: "name".into(),
                value: "\"a \\\" // b\"".into()
            }
        );
    }
    #[test]
    fn rejects_unbalanced_nodes() {
        assert!(parse("PART\n{\n name = x").is_err());
        assert!(parse("}").is_err());
    }
}
