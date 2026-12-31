use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use crate::config::{self, Entry, Node};

#[derive(Clone, Debug, PartialEq)]
pub struct PartNode {
    pub name: String,
    pub position: [f64; 3],
    pub direction: [f64; 3],
    pub size: Option<u32>,
    pub crossfeed: bool,
    pub rigid_attach: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PartResourceDefinition {
    pub name: String,
    pub amount: f64,
    pub max_amount: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PropellantDefinition {
    pub name: String,
    pub ratio: f64,
    pub ignore_for_isp: bool,
    pub resource_flow_mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EngineDefinition {
    pub max_thrust: f64,
    /// None means the CFG did not explicitly specify this property.
    pub throttle_locked: Option<bool>,
    pub propellants: Vec<PropellantDefinition>,
    pub atmosphere_curve: Vec<(f64, f64)>,
}

/// Part-level crossfeed flag from the CFG key `fuelCrossFeed`
/// (`Part.cs:564`, default true). `ModuleToggleCrossfeed` can override it at
/// runtime and saves its own `crossfeedStatus` on the module.
#[derive(Clone, Debug, PartialEq)]
pub struct PartDefinition {
    pub name: String,
    pub source: PathBuf,
    /// Some prebuilt objects do not declare a mass.
    pub mass: Option<f64>,
    pub fuel_cross_feed: bool,
    pub nodes: Vec<PartNode>,
    pub surface_node: Option<PartNode>,
    pub resources: Vec<PartResourceDefinition>,
    pub module_resources: Vec<String>,
    pub engines: Vec<EngineDefinition>,
}

#[derive(Clone, Debug, Default)]
pub struct PartCatalogue {
    parts: Vec<PartDefinition>,
    by_name: BTreeMap<String, usize>,
    by_craft_name: BTreeMap<String, usize>,
}

impl PartCatalogue {
    pub fn load(parts_root: impl AsRef<Path>) -> Result<Self, String> {
        let parts_root = parts_root.as_ref();
        if !fs::symlink_metadata(parts_root).is_ok_and(|m| m.file_type().is_dir()) {
            return Err(format!(
                "part catalogue root is not a directory: {}",
                parts_root.display()
            ));
        }
        let mut paths = Vec::new();
        collect_cfg_paths(parts_root, &mut paths)?;
        paths.sort();

        let mut catalogue = Self::default();
        for path in paths {
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            catalogue
                .add_cfg(&path, &text)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        if catalogue.parts.is_empty() {
            return Err(format!(
                "no PART definitions found under {}",
                parts_root.display()
            ));
        }
        Ok(catalogue)
    }

    fn add_cfg(&mut self, path: &Path, text: &str) -> Result<(), String> {
        let document = config::parse(text)?;
        for part in document.children("PART") {
            self.insert(parse_part(part, path.to_owned())?)?;
        }
        Ok(())
    }

    fn insert(&mut self, definition: PartDefinition) -> Result<(), String> {
        let craft_name = definition.name.replace('_', ".");
        if let Some(other) = self.by_craft_name.get(&craft_name) {
            return Err(format!(
                "duplicate or ambiguous part {craft_name:?}, also in {}",
                self.parts[*other].source.display()
            ));
        }
        let index = self.parts.len();
        self.by_name.insert(definition.name.clone(), index);
        self.by_craft_name.insert(craft_name, index);
        self.parts.push(definition);
        Ok(())
    }

    /// Opt in to legacy parts without overriding any current definition.
    /// Different names that serialize to the same craft key are still errors.
    pub fn with_fallback(mut self, fallback: Self) -> Result<Self, String> {
        for part in fallback.parts {
            if !self.by_name.contains_key(&part.name) {
                self.insert(part)?;
            }
        }
        Ok(self)
    }

    /// Build a catalogue from in-memory part CFG text. Intended for synthetic
    /// fixtures and tests; it never touches the filesystem.
    pub fn synthetic(text: &str) -> Result<Self, String> {
        let mut catalogue = Self::default();
        catalogue.add_cfg(Path::new("synthetic.cfg"), text)?;
        Ok(catalogue)
    }

    pub(crate) fn craft_part(&self, name: &str) -> Option<&PartDefinition> {
        self.by_craft_name
            .get(name)
            .map(|index| &self.parts[*index])
    }

    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn parts(&self) -> &[PartDefinition] {
        &self.parts
    }

    pub fn get(&self, name: &str) -> Option<&PartDefinition> {
        self.by_name.get(name).map(|index| &self.parts[*index])
    }
}

fn collect_cfg_paths(root: &Path, paths: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries = fs::read_dir(root)
        .map_err(|error| format!("{}: {error}", root.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("{}: {error}", root.display()))?;
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if kind.is_dir() {
            collect_cfg_paths(&path, paths)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("cfg"))
        {
            paths.push(path);
        }
    }
    Ok(())
}

fn parse_part(node: &Node, source: PathBuf) -> Result<PartDefinition, String> {
    let name = node.required("name")?.to_owned();
    let mass = node
        .values("mass")
        .next()
        .map(|_| parse_finite(node.required("mass")?, "mass"))
        .transpose()?;
    let surface_node = node
        .values("node_attach")
        .next()
        .map(|v| parse_part_node("srfAttach", v))
        .transpose()?;
    if mass.is_some_and(|value| value < 0.0) {
        return Err(format!("part {name:?}: mass must not be negative"));
    }
    // Part.fuelCrossFeed defaults to true (Part.cs:564); the stock CFG key is
    // `fuelCrossFeed`. A bare key is treated as true.
    let fuel_cross_feed = match value(node, "fuelCrossFeed") {
        Some(text) if !text.is_empty() => parse_bool(text)?,
        _ => true,
    };

    let mut nodes = Vec::new();
    let mut resources = Vec::new();
    let mut module_resources = Vec::new();
    let mut engines = Vec::new();
    for entry in &node.entries {
        match entry {
            Entry::Value { key, value } if key.starts_with("node_stack_") => {
                nodes.push(parse_part_node(
                    key.trim_start_matches("node_stack_"),
                    value,
                )?);
            }
            Entry::Node(child) if child.name == "RESOURCE" => {
                resources.push(parse_resource(child)?);
            }
            Entry::Node(child) if child.name == "MODULE" => {
                for resource in child.children("RESOURCE") {
                    let name = required_value(resource, "name")?.to_owned();
                    if !module_resources.contains(&name) {
                        module_resources.push(name);
                    }
                }
                if value(child, "name") == Some("ModuleEngines") {
                    engines.push(parse_engine(child)?);
                }
            }
            _ => {}
        }
    }

    Ok(PartDefinition {
        name,
        source,
        mass,
        fuel_cross_feed,
        nodes,
        surface_node,
        resources,
        module_resources,
        engines,
    })
}

fn parse_part_node(name: &str, values: &str) -> Result<PartNode, String> {
    let fields = values.split(',').map(str::trim).collect::<Vec<_>>();
    if fields.len() < 6 {
        return Err(format!(
            "node {name:?}: expected at least six comma-separated values"
        ));
    }
    let position = [
        parse_finite(fields[0], "node position")?,
        parse_finite(fields[1], "node position")?,
        parse_finite(fields[2], "node position")?,
    ];
    let direction = [
        parse_finite(fields[3], "node direction")?,
        parse_finite(fields[4], "node direction")?,
        parse_finite(fields[5], "node direction")?,
    ];
    let size = fields
        .get(6)
        .map(|value| {
            value
                .parse::<u32>()
                .map_err(|error| format!("node size {value:?}: {error}"))
        })
        .transpose()?;
    let crossfeed = match fields.get(7) {
        Some(value) => parse_bool(value)?,
        None => true,
    };
    let rigid_attach = match fields.get(8) {
        Some(value) => parse_bool(value)?,
        None => false,
    };
    Ok(PartNode {
        name: name.to_owned(),
        position,
        direction,
        size,
        crossfeed,
        rigid_attach,
    })
}

pub(crate) fn parse_resource(node: &Node) -> Result<PartResourceDefinition, String> {
    let name = node.required("name")?.to_owned();
    let amount = parse_finite(node.required("amount")?, "resource amount")?;
    let max_amount = parse_finite(node.required("maxAmount")?, "resource maxAmount")?;
    if amount < 0.0 || max_amount < 0.0 || amount > max_amount {
        return Err(format!("resource {name:?}: invalid amount bounds"));
    }
    Ok(PartResourceDefinition {
        name,
        amount,
        max_amount,
    })
}

fn parse_engine(node: &Node) -> Result<EngineDefinition, String> {
    let max_thrust = parse_finite(required_value(node, "maxThrust")?, "engine maxThrust")?;
    if max_thrust < 0.0 {
        return Err("engine maxThrust must not be negative".into());
    }
    let mut propellants = Vec::new();
    let mut atmosphere_curve = Vec::new();
    for child in children(node) {
        if child.name == "PROPELLANT" {
            let name = required_value(child, "name")?.to_owned();
            let ratio = parse_finite(required_value(child, "ratio")?, "propellant ratio")?;
            if ratio <= 0.0 {
                return Err(format!("propellant {name:?}: ratio must be positive"));
            }
            let ignore_for_isp = value(child, "ignoreForIsp")
                .map(parse_bool)
                .transpose()?
                .unwrap_or(false);
            let resource_flow_mode = value(child, "resourceFlowMode").map(str::to_owned);
            propellants.push(PropellantDefinition {
                name,
                ratio,
                ignore_for_isp,
                resource_flow_mode,
            });
        } else if child.name == "atmosphereCurve" {
            for entry in &child.entries {
                let Entry::Value { key, value } = entry else {
                    continue;
                };
                if key != "key" {
                    continue;
                }
                let fields = value.split_whitespace().collect::<Vec<_>>();
                if fields.len() < 2 {
                    return Err("atmosphereCurve key must contain pressure and Isp".into());
                }
                atmosphere_curve.push((
                    parse_finite(fields[0], "atmosphere pressure")?,
                    parse_finite(fields[1], "atmosphere Isp")?,
                ));
            }
        }
    }
    if propellants.is_empty() {
        return Err("ModuleEngines has no PROPELLANT entries".into());
    }
    Ok(EngineDefinition {
        max_thrust,
        throttle_locked: value(node, "throttleLocked").map(parse_bool).transpose()?,
        propellants,
        atmosphere_curve,
    })
}

fn children(node: &Node) -> impl Iterator<Item = &Node> {
    node.entries.iter().filter_map(|entry| match entry {
        Entry::Node(node) => Some(node),
        Entry::Value { .. } => None,
    })
}

fn value<'a>(node: &'a Node, key: &str) -> Option<&'a str> {
    node.entries.iter().find_map(|entry| match entry {
        Entry::Value {
            key: entry_key,
            value,
        } if entry_key == key => Some(value.as_str()),
        _ => None,
    })
}

fn required_value<'a>(node: &'a Node, key: &str) -> Result<&'a str, String> {
    value(node, key).ok_or_else(|| format!("node {:?}: missing {key}", node.name))
}

pub(crate) fn parse_finite(value: &str, field: &str) -> Result<f64, String> {
    let parsed = value
        .parse::<f64>()
        .map_err(|error| format!("{field} {value:?}: {error}"))?;
    parsed
        .is_finite()
        .then_some(parsed)
        .ok_or_else(|| format!("{field} must be finite"))
}

pub(crate) fn parse_bool(value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("invalid boolean {value:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_part_nodes_resources_and_engine_module() {
        let document = config::parse(
            "PART\n{\nname = testEngine\nmass = 1.25\nnode_stack_top = 0, 1, 0, 0, 1, 0, 1\nRESOURCE\n{\nname = LiquidFuel\namount = 90\nmaxAmount = 90\n}\nMODULE\n{\nname = ModuleEngines\nmaxThrust = 240\nPROPELLANT\n{\nname = LiquidFuel\nratio = 0.9\n}\natmosphereCurve\n{\nkey = 0 310\nkey = 1 265\n}\n}\n}",
        )
        .unwrap();
        let Entry::Node(part) = &document.entries[0] else {
            panic!("expected PART node")
        };
        let parsed = parse_part(part, PathBuf::from("synthetic.cfg")).unwrap();
        assert_eq!(parsed.name, "testEngine");
        assert_eq!(parsed.mass, Some(1.25));
        assert_eq!(parsed.nodes[0].name, "top");
        assert_eq!(parsed.resources[0].max_amount, 90.0);
        assert_eq!(parsed.engines[0].max_thrust, 240.0);
        assert_eq!(parsed.engines[0].propellants[0].ratio, 0.9);
        assert!(!parsed.engines[0].propellants[0].ignore_for_isp);
        assert_eq!(parsed.engines[0].propellants[0].resource_flow_mode, None);
        assert!(parsed.module_resources.is_empty());
        assert_eq!(
            parsed.engines[0].atmosphere_curve,
            [(0.0, 310.0), (1.0, 265.0)]
        );
    }

    #[test]
    #[ignore = "external input: set KSP_STOCK_PARTS to the installed GameData/Squad/Parts"]
    fn installed_stock_catalogue_contains_launch_parts() {
        let root = std::env::var_os("KSP_STOCK_PARTS")
            .expect("KSP_STOCK_PARTS must point to GameData/Squad/Parts");
        let catalogue = PartCatalogue::load(root).unwrap();
        eprintln!("loaded {} definitions", catalogue.len());
        assert!(catalogue.len() > 100);
        assert!(catalogue.get("mk1pod_v2").is_some());
        assert!(catalogue.get("fuelTankSmall").is_some());
        let engine = catalogue.get("liquidEngine").expect("stock LV-T30");
        assert_eq!(engine.engines.len(), 1);
        assert_eq!(engine.engines[0].max_thrust, 240.0);
    }

    #[test]
    fn rejects_invalid_resource_bounds_and_engine_ratios() {
        let resource =
            config::parse("RESOURCE\n{\nname = Fuel\namount = 2\nmaxAmount = 1\n}").unwrap();
        let Entry::Node(resource) = &resource.entries[0] else {
            panic!("expected RESOURCE node")
        };
        assert!(parse_resource(resource).is_err());

        let engine = config::parse(
            "MODULE\n{\nname = ModuleEngines\nmaxThrust = 1\nPROPELLANT\n{\nname = Fuel\nratio = 0\n}\n}",
        )
        .unwrap();
        let Entry::Node(engine) = &engine.entries[0] else {
            panic!("expected MODULE node")
        };
        assert!(parse_engine(engine).is_err());
    }

    #[test]
    fn parses_module_resources_and_propellant_routing_flags() {
        let document = config::parse(
            "PART {\nname = test\nmass = 1\nMODULE {\nname = ModuleAlternator\nRESOURCE {\nname = ElectricCharge\nrate = 6\n}\n}\nMODULE {\nname = ModuleEngines\nmaxThrust = 1\nPROPELLANT {\nname = Fuel\nratio = 1\nignoreForIsp = True\nresourceFlowMode = STAGE_PRIORITY_FLOW\n}\natmosphereCurve {\nkey = 0 100\n}\n}\n}",
        )
        .unwrap();
        let Entry::Node(part) = &document.entries[0] else {
            panic!("expected PART node")
        };
        let parsed = parse_part(part, PathBuf::from("synthetic.cfg")).unwrap();
        assert_eq!(parsed.module_resources, ["ElectricCharge"]);
        assert!(parsed.engines[0].propellants[0].ignore_for_isp);
        assert_eq!(
            parsed.engines[0].propellants[0]
                .resource_flow_mode
                .as_deref(),
            Some("STAGE_PRIORITY_FLOW")
        );
    }
}
