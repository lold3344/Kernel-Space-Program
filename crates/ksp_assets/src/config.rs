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

impl Node {
    pub(crate) fn children(&self, name: &str) -> impl Iterator<Item = &Node> {
        self.entries.iter().filter_map(move |entry| match entry {
            Entry::Node(node) if node.name == name => Some(node),
            _ => None,
        })
    }

    pub(crate) fn values(&self, key: &str) -> impl Iterator<Item = &str> {
        self.entries.iter().filter_map(move |entry| match entry {
            Entry::Value { key: k, value } if k == key => Some(value.as_str()),
            _ => None,
        })
    }

    pub(crate) fn required(&self, key: &str) -> Result<&str, String> {
        let mut values = self.values(key);
        let value = values
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{}: missing {key}", self.name))?;
        if values.next().is_some() {
            return Err(format!("{}: duplicate {key}", self.name));
        }
        Ok(value)
    }
}

pub fn parse(input: &str) -> Result<Node, String> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut stack = vec![Node {
        name: String::new(),
        entries: Vec::new(),
    }];
    let mut pending: Option<String> = None;
    for (index, raw) in input.lines().enumerate() {
        let mut quoted = false;
        let mut escaped = false;
        let mut tokens = Vec::new();
        let mut start = 0;
        let mut end = raw.len();
        for (i, ch) in raw.char_indices() {
            if ch == '"' && !escaped {
                quoted = !quoted;
            }
            if !quoted
                && raw[i..].starts_with("//")
                && (i == 0 || raw[..i].ends_with(char::is_whitespace))
            {
                end = i;
                break;
            }
            if !quoted && matches!(ch, '{' | '}') {
                tokens.push(raw[start..i].trim());
                tokens.push(&raw[i..i + 1]);
                start = i + 1;
            }
            escaped = ch == '\\' && !escaped;
        }
        tokens.push(raw[start..end].trim());
        for token in tokens.into_iter().filter(|token| !token.is_empty()) {
            // A bare directive is a flag unless the next token opens its node.
            if token != "{"
                && let Some(key) = pending.take()
            {
                stack.last_mut().unwrap().entries.push(Entry::Value {
                    key,
                    value: String::new(),
                });
            }
            if token == "{" {
                let name = pending
                    .take()
                    .ok_or_else(|| format!("line {}: missing node name", index + 1))?;
                stack.push(Node {
                    name,
                    entries: Vec::new(),
                });
            } else if token == "}" {
                if stack.len() == 1 {
                    return Err(format!("line {}: unexpected closing brace", index + 1));
                }
                let node = stack.pop().unwrap();
                stack.last_mut().unwrap().entries.push(Entry::Node(node));
            } else if let Some((key, value)) = token.split_once('=') {
                if key.trim().is_empty() {
                    return Err(format!("line {}: invalid value", index + 1));
                }
                stack.last_mut().unwrap().entries.push(Entry::Value {
                    key: key.trim().into(),
                    value: value.trim().into(),
                });
            } else {
                pending = Some(token.into());
            }
        }
    }
    if let Some(key) = pending.take() {
        stack.last_mut().unwrap().entries.push(Entry::Value {
            key,
            value: String::new(),
        });
    }
    if stack.len() != 1 {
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
    fn bom_flags_quoted_braces_and_adjacent_closers() {
        let root = parse("\u{feff}PART { MODULE {\nflag\ntext = \"} // {\" // }\n}  }").unwrap();
        let part = root.children("PART").next().unwrap();
        let module = part.children("MODULE").next().unwrap();
        assert_eq!(module.values("flag").next(), Some(""));
        assert_eq!(module.required("text").unwrap(), "\"} // {\"");
    }

    #[test]
    fn rejects_unbalanced_nodes() {
        assert!(parse("PART\n{\n name = x").is_err());
        assert!(parse("}").is_err());
    }
}
