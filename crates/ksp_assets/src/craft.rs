//! Read-only import of linked VAB craft. Positions and XYZW rotations are in
//! the saved editor frame, not a launch site or the integrator's world frame.

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use crate::{
    config::{self, Node},
    part_catalogue::{
        PartCatalogue, PartDefinition, PartResourceDefinition, parse_bool, parse_finite,
        parse_resource,
    },
};

/// Densities in tonnes per saved resource unit, plus each resource's KSP flow
/// mode (`RESOURCE_DEFINITION.flowMode`). A zero density is distinct from an
/// unknown resource: the latter cannot be included in a mass sum. A missing
/// `flowMode` uses `NO_FLOW`, the C# `ResourceFlowMode` default (enum value 0).
#[derive(Debug)]
pub struct ResourceDensities {
    densities: BTreeMap<String, f64>,
    flow_modes: BTreeMap<String, String>,
}

impl ResourceDensities {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let doc = config::parse(text)?;
        let mut densities = BTreeMap::new();
        let mut flow_modes = BTreeMap::new();
        for resource in doc.children("RESOURCE_DEFINITION") {
            let name = resource.required("name")?;
            let density = parse_finite(resource.required("density")?, "density")?;
            if density < 0.0 || densities.insert(name.to_owned(), density).is_some() {
                return Err(format!("negative or duplicate density for {name}"));
            }
            let mode = resource
                .values("flowMode")
                .next()
                .unwrap_or("NO_FLOW")
                .to_owned();
            flow_modes.insert(name.to_owned(), mode);
        }
        if densities.is_empty() {
            return Err("no RESOURCE_DEFINITION entries".into());
        }
        Ok(Self {
            densities,
            flow_modes,
        })
    }

    pub fn get(&self, name: &str) -> Option<f64> {
        self.densities.get(name).copied()
    }

    /// Raw `flowMode` string for a resource, `NO_FLOW` when omitted.
    pub fn flow_mode(&self, name: &str) -> Option<&str> {
        self.flow_modes.get(name).map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CraftMass {
    pub dry_tonnes: f64,
    pub resource_tonnes: f64,
    pub total_tonnes: f64,
}

#[derive(Debug)]
pub struct Craft<'a> {
    pub ship: String,
    pub version: String,
    parts: Vec<CraftPart<'a>>,
    assembly_order: Vec<usize>,
}

#[derive(Debug)]
pub struct CraftPart<'a> {
    pub definition: &'a PartDefinition,
    pub instance: String,
    pub persistent_id: u32,
    pub position: [f64; 3],
    pub rotation_xyzw: [f64; 4],
    pub inverse_stage: i32,
    pub resource_priority_offset: i32,
    pub decouple_stage: i32,
    pub module_mass: f64,
    pub resources: Vec<SavedResource>,
    pub engines: Vec<SavedEngine>,
    pub fuel_cross_feed: Option<bool>,
    /// Parent index in file order; absent only on the root.
    pub attachment: Option<(usize, Attachment)>,
}

#[derive(Debug)]
pub struct SavedResource {
    pub store: PartResourceDefinition,
    pub flow_state: bool,
    pub flow_mode: SavedFlowMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SavedFlowMode {
    None,
    Out,
    In,
    #[default]
    Both,
}

#[derive(Debug)]
pub struct SavedEngine {
    pub enabled: bool,
    pub staging_enabled: bool,
    pub thrust_percentage: f64,
    pub ignited: bool,
}

#[derive(Debug)]
pub enum Attachment {
    Surface,
    Stack {
        parent: StackEndpoint,
        child: StackEndpoint,
    },
}

#[derive(Debug)]
pub struct StackEndpoint {
    /// Index into the owning part definition's stack nodes. The saved offset
    /// may differ from the base node (e.g. a variant or a rescaled model).
    pub node: usize,
    pub offset: [f64; 3],
}

impl<'a> Craft<'a> {
    pub fn load(path: impl AsRef<Path>, catalogue: &'a PartCatalogue) -> Result<Self, String> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text, catalogue).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str, catalogue: &'a PartCatalogue) -> Result<Self, String> {
        let doc = config::parse(text)?;
        if doc.required("type")? != "VAB" {
            return Err("expected VAB craft".into());
        }
        let nodes: Vec<_> = doc.children("PART").collect();
        let mut parts = Vec::with_capacity(nodes.len());
        let mut instances = BTreeMap::new();
        let mut persistent_ids = BTreeSet::new();
        let mut suffixes = BTreeSet::new();
        for (index, node) in nodes.iter().enumerate() {
            let instance = node.required("part")?;
            let (name, suffix) = instance
                .rsplit_once('_')
                .ok_or_else(|| format!("invalid part reference {instance:?}"))?;
            let suffix = suffix
                .parse::<u32>()
                .map_err(|_| format!("invalid part suffix {instance:?}"))?;
            if !suffixes.insert(suffix) {
                return Err(format!("duplicate instance id {instance:?}"));
            }
            instances.insert(instance, index);
            let definition = catalogue
                .craft_part(name)
                .ok_or_else(|| format!("unknown part {instance:?}"))?;
            let part =
                parse_part(node, instance, definition).map_err(|e| format!("{instance}: {e}"))?;
            if !persistent_ids.insert(part.persistent_id) {
                return Err(format!(
                    "{instance}: duplicate persistentId {}",
                    part.persistent_id
                ));
            }
            parts.push(part);
        }
        let Topology {
            parents,
            order: assembly_order,
        } = topology(&nodes, &instances)?;
        resolve_attachments(&nodes, &instances, &parents, &mut parts)?;
        Ok(Self {
            ship: doc.required("ship")?.to_owned(),
            version: doc.required("version")?.to_owned(),
            parts,
            assembly_order,
        })
    }

    /// File-level accounting only, not a runtime evaluation of part modules.
    /// Include every saved resource (also locked stores), never the prefab fill.
    pub fn mass(&self, densities: &ResourceDensities) -> Result<CraftMass, String> {
        let mut dry_tonnes = 0.0;
        let mut resource_tonnes = 0.0;
        for part in &self.parts {
            let mass = part
                .definition
                .mass
                .ok_or_else(|| format!("{}: missing base mass", part.instance))?
                + part.module_mass;
            if !mass.is_finite() || mass < 0.0 {
                return Err(format!("{}: invalid dry mass", part.instance));
            }
            dry_tonnes += mass;
            for saved in &part.resources {
                let store = &saved.store;
                let density = densities
                    .get(&store.name)
                    .ok_or_else(|| format!("{}: unknown resource {}", part.instance, store.name))?;
                resource_tonnes += store.amount * density;
            }
        }
        let total_tonnes = dry_tonnes + resource_tonnes;
        if !total_tonnes.is_finite() || total_tonnes <= 0.0 {
            return Err("invalid craft mass".into());
        }
        Ok(CraftMass {
            dry_tonnes,
            resource_tonnes,
            total_tonnes,
        })
    }

    pub fn parts(&self) -> &[CraftPart<'a>] {
        &self.parts
    }

    /// File indices, root first and parents before children, in link order.
    pub fn assembly_order(&self) -> &[usize] {
        &self.assembly_order
    }
}

fn vector<const N: usize>(text: &str, separator: char, field: &str) -> Result<[f64; N], String> {
    let mut fields = text.split(separator).map(str::trim);
    let mut result = [0.0; N];
    for item in &mut result {
        *item = parse_finite(
            fields.next().ok_or_else(|| format!("short {field}"))?,
            field,
        )?;
    }
    if fields.next().is_some() {
        return Err(format!("too many values for {field}"));
    }
    Ok(result)
}

fn parse_part<'a>(
    node: &Node,
    instance: &str,
    definition: &'a PartDefinition,
) -> Result<CraftPart<'a>, String> {
    let rotation_xyzw = vector(node.required("rot")?, ',', "rot")?;
    let norm_squared = rotation_xyzw.iter().map(|x| x * x).sum::<f64>();
    if (norm_squared - 1.0).abs() > 1e-5 {
        return Err("non-unit rot".into());
    }
    let stage = |key: &str| {
        node.required(key)?
            .parse::<i32>()
            .ok()
            .filter(|&n| n >= -1)
            .ok_or_else(|| format!("invalid {key}"))
    };
    let mut resources = Vec::new();
    let mut names = BTreeSet::new();
    for resource in node.children("RESOURCE") {
        let store = parse_resource(resource)?;
        if !names.insert(resource.required("name")?) {
            return Err(format!("duplicate resource {}", store.name));
        }
        resources.push(SavedResource {
            store,
            flow_state: parse_bool(resource.required("flowState")?)?,
            flow_mode: resource
                .values("flowMode")
                .next()
                .map(parse_saved_flow_mode)
                .transpose()?
                .unwrap_or_default(),
        });
    }
    let mut engines = Vec::new();
    let mut fuel_cross_feed = None;
    for module in node.children("MODULE") {
        match module.required("name")? {
            "ModuleToggleCrossfeed" => {
                let status = parse_bool(module.required("crossfeedStatus")?)?;
                if fuel_cross_feed.replace(status).is_some() {
                    return Err("multiple ModuleToggleCrossfeed states".into());
                }
            }
            "ModuleEngines" => {
                let thrust_percentage =
                    parse_finite(module.required("thrustPercentage")?, "thrustPercentage")?;
                if !(0.0..=100.0).contains(&thrust_percentage) {
                    return Err("thrustPercentage out of bounds".into());
                }
                engines.push(SavedEngine {
                    enabled: parse_bool(module.required("isEnabled")?)?,
                    staging_enabled: parse_bool(module.required("stagingEnabled")?)?,
                    thrust_percentage,
                    ignited: module
                        .values("EngineIgnited")
                        .next()
                        .map(parse_bool)
                        .transpose()?
                        .unwrap_or(false),
                });
            }
            "ModuleEnginesFX" => return Err("unsupported ModuleEnginesFX".into()),
            _ => {}
        }
    }
    if engines.len() != definition.engines.len() {
        return Err("ModuleEngines count differs from definition".into());
    }
    Ok(CraftPart {
        definition,
        instance: instance.to_owned(),
        persistent_id: node
            .required("persistentId")?
            .parse()
            .map_err(|_| "invalid persistentId")?,
        position: vector(node.required("pos")?, ',', "pos")?,
        rotation_xyzw,
        inverse_stage: stage("istg")?,
        resource_priority_offset: node
            .values("resPri")
            .next()
            .unwrap_or("0")
            .parse()
            .map_err(|_| "invalid resPri")?,
        decouple_stage: stage("dstg")?,
        module_mass: parse_finite(node.required("modMass")?, "modMass")?,
        engines,
        fuel_cross_feed,
        resources,
        attachment: None,
    })
}

fn parse_saved_flow_mode(text: &str) -> Result<SavedFlowMode, String> {
    match text {
        "None" => Ok(SavedFlowMode::None),
        "Out" => Ok(SavedFlowMode::Out),
        "In" => Ok(SavedFlowMode::In),
        "Both" => Ok(SavedFlowMode::Both),
        _ => Err(format!("unsupported saved resource flowMode {text:?}")),
    }
}

struct Topology {
    parents: Vec<Option<usize>>,
    order: Vec<usize>,
}

fn topology(nodes: &[&Node], instances: &BTreeMap<&str, usize>) -> Result<Topology, String> {
    let mut parents = vec![None; nodes.len()];
    let mut children = vec![Vec::new(); nodes.len()];
    for (parent, node) in nodes.iter().enumerate() {
        for link in node.values("link") {
            let &child = instances
                .get(link)
                .ok_or_else(|| format!("unknown link {link:?}"))?;
            if parent == child || parents[child].replace(parent).is_some() {
                return Err(format!("self or repeated parent link to {link:?}"));
            }
            children[parent].push(child);
        }
    }
    let mut roots = parents
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.is_none().then_some(i));
    let root = roots.next().ok_or("missing root")?;
    if roots.next().is_some() {
        return Err("multiple roots".into());
    }
    // Every non-root has exactly one incoming link. A disconnected cycle
    // can still coexist with a valid root, so require full reachability.
    let mut order = vec![root];
    let mut cursor = 0;
    while cursor < order.len() {
        order.extend_from_slice(&children[order[cursor]]);
        cursor += 1;
    }
    if order.len() != nodes.len() {
        return Err("disconnected cycle".into());
    }
    Ok(Topology { parents, order })
}

fn resolve_attachments(
    nodes: &[&Node],
    instances: &BTreeMap<&str, usize>,
    parents: &[Option<usize>],
    parts: &mut [CraftPart<'_>],
) -> Result<(), String> {
    let mut endpoints = BTreeMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let part = &parts[index];
        let mut occupied = BTreeSet::new();
        for entry in node.values("attN") {
            let (name, rest) = entry.split_once(',').ok_or("invalid attN")?;
            let (target, offset) = rest.rsplit_once('_').ok_or("missing attN offset")?;
            let &other = instances
                .get(target)
                .ok_or_else(|| format!("unknown attN target {target:?}"))?;
            if parents[index] != Some(other) && parents[other] != Some(index) {
                return Err(format!("attN target {target:?} is not linked"));
            }
            let mut matches = part
                .definition
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.name == name);
            let (slot, _) = matches
                .next()
                .ok_or_else(|| format!("{}: unknown stack node {name}", part.instance))?;
            if matches.next().is_some() || !occupied.insert(slot) {
                return Err(format!(
                    "{}: ambiguous or reused stack node {name}",
                    part.instance
                ));
            }
            let endpoint = StackEndpoint {
                node: slot,
                offset: vector(offset, '|', "attN offset")?,
            };
            if endpoints.insert((index, other), endpoint).is_some() {
                return Err(format!("duplicate attN to {target}"));
            }
        }
    }
    for (index, node) in nodes.iter().enumerate() {
        let part = &mut parts[index];
        let mode = node.required("attm")?;
        let surface = node.values("srfN").next().is_some();
        let Some(parent) = parents[index] else {
            if surface || mode != "0" {
                return Err("unexpected root attachment".into());
            }
            continue;
        };
        let attachment = match (mode, surface) {
            ("1", true) => {
                let (name, target) = node
                    .required("srfN")?
                    .split_once(',')
                    .ok_or("invalid srfN")?;
                if instances.get(target) != Some(&parent)
                    || part
                        .definition
                        .surface_node
                        .as_ref()
                        .is_none_or(|n| n.name != name)
                {
                    return Err(format!("{}: invalid surface node or parent", part.instance));
                }
                Attachment::Surface
            }
            ("0", false) => Attachment::Stack {
                parent: endpoints
                    .remove(&(parent, index))
                    .ok_or_else(|| format!("{}: missing parent attN", part.instance))?,
                child: endpoints
                    .remove(&(index, parent))
                    .ok_or_else(|| format!("{}: missing child attN", part.instance))?,
            },
            _ => return Err(format!("{}: inconsistent attm and srfN", part.instance)),
        };
        part.attachment = Some((parent, attachment));
    }
    if !endpoints.is_empty() {
        return Err("unexpected stack endpoint on surface link".into());
    }
    Ok(())
}
