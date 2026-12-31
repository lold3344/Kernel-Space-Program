//! Validation of a loaded VAB craft into a `ksp_core` vessel model.
//!
//! This module is a file-to-model bridge on top of the read-only importer in
//! `ksp_assets::craft`. It checks that the saved data is internally consistent
//! and that every mapped quantity is supported by the part CFG definitions,
//! the saved craft values, or the resource density file. It does not evaluate
//! Unity modules, model geometry, contact, staging activation, or runtime
//! engine rules beyond the CFG values.
//!
//! Source semantics used here (recovered KSP `Assembly-CSharp`):
//! - `Part.fuelCrossFeed` defaults to true (`Part.cs:564`) and is set from the
//!   part CFG key `fuelCrossFeed` when present (stock `aerodynamicNoseCone.cfg`
//!   sets it false). `ModuleToggleCrossfeed` instead saves `crossfeedStatus`
//!   on the module and copies it to `part.fuelCrossFeed` at load.
//! - Stack node crossfeed is the 9th comma-separated field of `node_stack_*`
//!   (`PartLoader.cs:2418-2447`, `AttachNode(crossfeed)`), defaulting to true
//!   when omitted (`AttachNode.cs:81`).
//! - `PartSet.AddPartToSet` (`PartSet.cs:2079-2327`) walks crossfeed edges:
//!   a part only passes fuel to others when its own `fuelCrossFeed` is true,
//!   surface children count only when both the parent and the child crossfeed
//!   and the child is surface-attached, and stack children require the parent
//!   node's `ResourceXFeed` and `NoCrossFeedNodeKey` to not block the node.
//! - `Part.GetResourcePriority` is `inverseStage * 10 + resourcePriorityOffset`;
//!   the saved craft stores the offset as `resPri` (0 in the observed files).
//! - `PartResource.Load` reads `flowMode` with default `Both`
//!   (`PartResource.cs:245`).
//! - `ModuleEngines.SetupPropellant` (`ModuleEngines.cs:416-481`):
//!   `mixtureDensity = sum(density * ratio)` over propellants with
//!   `!ignoreForIsp`. `RequestPropellant` (`ModuleEngines.cs:807-900`) converts
//!   the requested propellant mass to a mixture request
//!   `units = mass / mixtureDensity`, then asks each propellant for
//!   `units * ratio` units. This is exactly what `Propulsion` models with
//!   `mass_fraction = density * ratio / mixtureDensity` and per-unit density
//!   `1`, provided every propellant has `ignoreForIsp == false`, no
//!   `resourceFlowMode` override, and one routing mode (`STACK_PRIORITY_SEARCH`
//!   for the observed LiquidFuel/Oxidizer and `NO_FLOW` for SolidFuel are the
//!   only modes the core router can reproduce for a self-contained craft).
//! - `Propellant.GetFlowMode` (`Propellant.cs:220`) falls back to the
//!   resource definition's `flowMode` when the propellant CFG has no
//!   `resourceFlowMode`. Stock `ResourcesGeneric.cfg` gives LiquidFuel and
//!   Oxidizer `STACK_PRIORITY_SEARCH` and SolidFuel `NO_FLOW`. `NO_FLOW` in KSP
//!   still draws from the engine's own part first (`Part.RequestResource`
//!   default branch uses the local part), which equals `RoutingMode::Local`
//!   when the engine's tanks live on the engine part, as with stock SRBs.
//!
//! Rejected with a typed error instead of guessed:
//! - engines with zero or invalid propellant ratios, a missing vacuum Isp key,
//!   negative thrust, or any propellant with `ignoreForIsp`, a CFG
//!   `resourceFlowMode` override, or a resource flow mode the core router
//!   cannot reproduce (only `NO_FLOW` and `STACK_PRIORITY_SEARCH`);
//! - mixed flow modes inside one engine mixture;
//! - parts without a CFG mass, negative `modMass`, or invalid saved values;
//! - saved resource entries not declared by the part or its modules, or whose
//!   CFG capacity cannot be reconciled;
//! - `ModuleEnginesFX` (the importer already rejects it).

use crate::flight::VesselState;
use crate::part::{Attachment as CoreAttachment, AttachmentKind, PartId};
use crate::propulsion::{EngineConfig, EngineId, Propellant, Propulsion};
use crate::resource::{FlowMode, PartResource};
use crate::resources::{RoutedResources, RoutingMode};
use crate::session::{Session, SessionError, SessionVesselId};
use crate::vessel::VesselStore;
use ksp_assets::craft::{Attachment, Craft, ResourceDensities, SavedFlowMode};
use ksp_assets::part_catalogue::EngineDefinition;
use std::collections::BTreeSet;

/// Standard gravity used by KSP `ModuleEngines` arithmetic
/// (`public float g = 9.80665f;`).
pub const KSP_G: f64 = 9.80665;

/// One resolved engine: CFG definition data plus the saved module state.
#[derive(Clone, Debug, PartialEq)]
pub struct AssemblyEngine {
    /// Index into `Craft::parts()`.
    pub part: usize,
    /// Index into the `Propulsion` store.
    pub id: EngineId,
    /// CFG `maxThrust`, kN.
    pub max_thrust: f64,
    /// CFG `throttleLocked`; absent means false (KSP default).
    pub throttle_locked: bool,
    /// CFG `atmosphereCurve` keys `(pressure_atm, Isp_s)`.
    pub atmosphere_isp: Vec<(f64, f64)>,
    /// Saved module `isEnabled`.
    pub enabled: bool,
    /// Saved module `stagingEnabled`.
    pub staging_enabled: bool,
    /// Saved `thrustPercentage`, percent in `[0, 100]`.
    pub thrust_percentage: f64,
    /// Saved `EngineIgnited` flag, defaulting to false when absent.
    pub ignited: bool,
}

/// Typed reasons a saved craft cannot be turned into a core model.
#[derive(Clone, Debug, PartialEq)]
pub enum AssemblyError {
    EmptyCraft,
    /// A non-root part has no parent after import (importer invariant break).
    MissingParent {
        part: usize,
    },
    /// A parent appears after its child in `assembly_order` (importer break).
    ParentNotBuilt {
        part: usize,
        parent: usize,
    },
    MissingBaseMass {
        part: usize,
    },
    InvalidMass {
        part: usize,
    },
    NegativeModuleMass {
        part: usize,
    },
    MissingDefinitionNode {
        part: usize,
        node: usize,
    },
    MissingDefinitionResource {
        part: usize,
        name: String,
    },
    /// Saved amount or capacity differs from the definition entry.
    ResourceAmountMismatch {
        part: usize,
        name: String,
    },
    UnknownDensity {
        name: String,
    },
    InvalidDensity {
        name: String,
    },
    UnsupportedPropellants {
        part: usize,
    },
    MissingVacuumIsp {
        part: usize,
    },
    InvalidEngineParameters {
        part: usize,
    },
    EngineCountMismatch {
        part: usize,
    },
    /// Propellant `ignoreForIsp` is not stored by the importer; accept only
    /// absent/false, but the parser currently does not retain the flag.
    UnsupportedPropellantFlag {
        part: usize,
        name: String,
    },
    /// `resourceFlowMode` on a propellant is not parsed yet; reject craft where
    /// the CFG explicitly sets it (importer currently cannot show it, see
    /// `part_catalogue.rs`).
    UnsupportedPropellantFlowMode {
        part: usize,
        name: String,
    },
    /// A propellant's resource flow mode is not one the core router implements.
    UnsupportedResourceFlowMode {
        part: usize,
        name: String,
    },
    InvalidResourcePriority {
        part: usize,
    },
    /// One engine mixture mixes different routing modes.
    MixedRoutingModes {
        part: usize,
    },
    /// Core store rejected an engine or tank insertion.
    CoreRejected {
        part: usize,
    },
    /// A surface-attached part cannot carry a network-routed engine propellant:
    /// the craft file does not retain the attach node's ResourceXFeed decision.
    SurfaceResourcePort {
        part: usize,
    },
    /// Session registration failed.
    Session(SessionError),
}

impl std::fmt::Display for AssemblyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyCraft => write!(f, "craft has no parts"),
            Self::MissingParent { part } => {
                write!(f, "part {part} is not the root but has no parent")
            }
            Self::ParentNotBuilt { part, parent } => {
                write!(f, "part {part}: parent {parent} is not built yet")
            }
            Self::MissingBaseMass { part } => write!(f, "part {part}: definition has no mass"),
            Self::InvalidMass { part } => write!(f, "part {part}: invalid mass"),
            Self::NegativeModuleMass { part } => write!(f, "part {part}: negative module mass"),
            Self::MissingDefinitionNode { part, node } => {
                write!(f, "part {part}: definition lacks node index {node}")
            }
            Self::MissingDefinitionResource { part, name } => {
                write!(
                    f,
                    "part {part}: saved resource {name} has no definition entry"
                )
            }
            Self::ResourceAmountMismatch { part, name } => {
                write!(
                    f,
                    "part {part}: saved {name} differs from the definition capacity"
                )
            }
            Self::UnknownDensity { name } => write!(f, "unknown resource density {name}"),
            Self::InvalidDensity { name } => write!(f, "invalid resource density {name}"),
            Self::UnsupportedPropellants { part } => {
                write!(f, "part {part}: propellant mixture is not mapped")
            }
            Self::MissingVacuumIsp { part } => {
                write!(f, "part {part}: atmosphereCurve has no vacuum key")
            }
            Self::InvalidEngineParameters { part } => {
                write!(f, "part {part}: invalid thrust or Isp")
            }
            Self::EngineCountMismatch { part } => {
                write!(
                    f,
                    "part {part}: saved ModuleEngines count differs from definition"
                )
            }
            Self::UnsupportedPropellantFlag { part, name } => {
                write!(f, "part {part}: propellant {name} uses an unsupported flag")
            }
            Self::UnsupportedPropellantFlowMode { part, name } => {
                write!(
                    f,
                    "part {part}: propellant {name} declares a flow mode override"
                )
            }
            Self::UnsupportedResourceFlowMode { part, name } => {
                write!(
                    f,
                    "part {part}: resource {name} has an unsupported flow mode"
                )
            }
            Self::InvalidResourcePriority { part } => {
                write!(f, "part {part}: invalid resource priority")
            }
            Self::MixedRoutingModes { part } => {
                write!(f, "part {part}: engine mixture mixes routing modes")
            }
            Self::CoreRejected { part } => {
                write!(f, "part {part}: core store rejected a tank or engine")
            }
            Self::SurfaceResourcePort { part } => {
                write!(
                    f,
                    "part {part}: surface-attached part cannot carry saved tanks"
                )
            }
            Self::Session(error) => {
                write!(f, "session registration failed: {error:?}")
            }
        }
    }
}

impl std::error::Error for AssemblyError {}

/// A propellant as mapped to the core mixture model.
#[derive(Clone, Debug, PartialEq)]
pub struct AssemblyPropellant {
    pub name: String,
    pub resource_id: i32,
    /// KSP CFG `ratio` (mass units per unit mixture mass).
    pub ratio: f64,
    /// KSP `mixtureDensity` share `density * ratio / mixtureDensity`; feeds
    /// `Propellant::mass_fraction` after normalization.
    pub mass_fraction: f64,
    /// `density * ratio` (KSP contribution to `mixtureDensity`).
    pub mixture_density: f64,
    pub routing: RoutingMode,
}

/// Stable numeric ID per resource name, assigned in first-use order over saved
/// tanks and engine propellants. Tank and propellant IDs share this namespace.
#[derive(Clone, Debug, Default)]
pub struct ResourceIds {
    names: Vec<String>,
}

impl ResourceIds {
    pub fn from_craft(craft: &Craft<'_>) -> Self {
        let mut ids = Self::default();
        for part in craft.parts() {
            for saved in &part.resources {
                ids.intern(&saved.store.name);
            }
            for engine in &part.definition.engines {
                for propellant in &engine.propellants {
                    ids.intern(&propellant.name);
                }
            }
        }
        ids
    }

    fn intern(&mut self, name: &str) -> i32 {
        if let Some(index) = self.names.iter().position(|known| known == name) {
            return index as i32;
        }
        self.names.push(name.to_owned());
        (self.names.len() - 1) as i32
    }

    pub fn id_of(&self, name: &str) -> Option<i32> {
        self.names
            .iter()
            .position(|known| known == name)
            .map(|i| i as i32)
    }

    pub fn name_of(&self, id: i32) -> Option<&str> {
        usize::try_from(id)
            .ok()
            .and_then(|i| self.names.get(i))
            .map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// Validated, owned model of one craft. `PartId(n)` corresponds to
/// `Craft::parts()[Craft::assembly_order()[n]]`, so `PartId(0)` is the root.
#[derive(Debug)]
pub struct AssembledCraft<'c> {
    pub craft: &'c Craft<'c>,
    pub vessel: VesselStore,
    pub resources: RoutedResources,
    pub propulsion: Propulsion,
    pub engines: Vec<AssemblyEngine>,
    pub resource_ids: ResourceIds,
    /// Dry mass (CFG base mass plus saved `modMass`) over all parts, tonnes.
    pub dry_mass: f64,
    /// Saved resource mass (`amount * density` per saved store), tonnes.
    pub resource_mass: f64,
}

impl AssembledCraft<'_> {
    pub fn total_mass(&self) -> f64 {
        self.dry_mass + self.resource_mass
    }

    /// Core `PartId` for a file-order part index.
    pub fn part_id(&self, file_index: usize) -> Option<PartId> {
        self.craft
            .assembly_order()
            .iter()
            .position(|&index| index == file_index)
            .map(PartId)
    }

    /// Register this assembled craft into a Session with caller-provided rigid-body state.
    pub fn register_session(
        &self,
        session: &mut Session,
        body: VesselState,
    ) -> Result<SessionVesselId, AssemblyError> {
        session
            .register_vessel(body)
            .map_err(AssemblyError::Session)
    }
}

/// Map a CFG `RESOURCE_DEFINITION.flowMode` string to the core router scope.
///
/// Only modes implemented by `ksp_core` are accepted. `NO_FLOW` maps to
/// `Local` because KSP still serves an engine's own part in the default
/// branch of `Part.RequestResource`; the file layout cannot express anything
/// else for a self-contained craft.
pub fn routing_from_resource_flow_mode(name: &str) -> Option<RoutingMode> {
    match name {
        "NO_FLOW" => Some(RoutingMode::Local),
        "STACK_PRIORITY_SEARCH" => Some(RoutingMode::Stack),
        _ => None,
    }
}

/// Compute one engine's core configuration and mixture from its CFG
/// definition and the loaded densities.
///
/// `maxFuelFlow = maxThrust / (atmosphereCurve.Evaluate(0) * g)` with the
/// module constant `g = 9.80665` (`ModuleEngines.cs:1061`). Mixture
/// fractions follow `SetupPropellant`/`RequestPropellant`: with
/// `mixtureDensity = sum(density_i * ratio_i)`, requesting mass `m` asks each
/// propellant for `m / mixtureDensity * ratio_i` units. The core asks for
/// `m * mass_fraction_i / density_i` units, so `mass_fraction_i =
/// density_i * ratio_i / mixtureDensity` and the stored per-unit density is 1.
pub fn engine_model(
    definition: &EngineDefinition,
    densities: &ResourceDensities,
) -> Result<(EngineConfig, Vec<AssemblyPropellant>), EngineModelError> {
    if definition.propellants.is_empty() {
        return Err(EngineModelError::Propellants);
    }
    let mut mixture_density = 0.0;
    let mut routing: Option<RoutingMode> = None;
    let mut parts = Vec::with_capacity(definition.propellants.len());
    for propellant in &definition.propellants {
        if propellant.ignore_for_isp {
            return Err(EngineModelError::IgnoreForIsp(propellant.name.clone()));
        }
        if propellant.resource_flow_mode.is_some() {
            return Err(EngineModelError::PropellantFlowMode(
                propellant.name.clone(),
            ));
        }
        if !propellant.ratio.is_finite() || propellant.ratio <= 0.0 {
            return Err(EngineModelError::Parameters);
        }
        let density = densities
            .get(&propellant.name)
            .ok_or_else(|| EngineModelError::UnknownDensity(propellant.name.clone()))?;
        if !density.is_finite() || density <= 0.0 {
            return Err(EngineModelError::InvalidDensity(propellant.name.clone()));
        }
        let mode = densities
            .flow_mode(&propellant.name)
            .ok_or_else(|| EngineModelError::UnknownFlowMode(propellant.name.clone()))?;
        let mode = routing_from_resource_flow_mode(mode)
            .ok_or_else(|| EngineModelError::UnsupportedFlowMode(propellant.name.clone()))?;
        if let Some(existing) = routing
            && existing != mode
        {
            return Err(EngineModelError::MixedRoutingModes);
        }
        routing = Some(mode);
        let contribution = density * propellant.ratio;
        mixture_density += contribution;
        parts.push(AssemblyPropellant {
            name: propellant.name.clone(),
            resource_id: 0,
            ratio: propellant.ratio,
            mass_fraction: contribution,
            mixture_density: contribution,
            routing: mode,
        });
    }
    if !mixture_density.is_finite() || mixture_density <= 0.0 {
        return Err(EngineModelError::Parameters);
    }
    for part in &mut parts {
        part.mass_fraction /= mixture_density;
    }
    let vacuum_isp = definition
        .atmosphere_curve
        .iter()
        .find(|(pressure, _)| *pressure == 0.0)
        .map(|(_, isp)| *isp)
        .ok_or(EngineModelError::MissingVacuumIsp)?;
    if !vacuum_isp.is_finite()
        || vacuum_isp <= 0.0
        || !definition.max_thrust.is_finite()
        || definition.max_thrust < 0.0
    {
        return Err(EngineModelError::Parameters);
    }
    let max_fuel_flow = definition.max_thrust / (vacuum_isp * KSP_G);
    if !max_fuel_flow.is_finite() || max_fuel_flow < 0.0 {
        return Err(EngineModelError::Parameters);
    }
    Ok((
        EngineConfig {
            max_fuel_flow,
            flow_multiplier: 1.0,
            mult_flow: 1.0,
            isp: [vacuum_isp, KSP_G, 1.0],
        },
        parts,
    ))
}

/// Typed failure reasons for [`engine_model`].
#[derive(Clone, Debug, PartialEq)]
pub enum EngineModelError {
    Propellants,
    IgnoreForIsp(String),
    PropellantFlowMode(String),
    UnknownDensity(String),
    InvalidDensity(String),
    UnknownFlowMode(String),
    UnsupportedFlowMode(String),
    MixedRoutingModes,
    MissingVacuumIsp,
    Parameters,
}

/// Build core stores from a validated `Craft`.
///
/// Nothing is registered with any external session here; partial stores are
/// dropped on error.
pub fn assemble<'c>(
    craft: &'c Craft<'c>,
    densities: &ResourceDensities,
) -> Result<AssembledCraft<'c>, AssemblyError> {
    let parts = craft.parts();
    let order = craft.assembly_order();
    if parts.is_empty() || order.is_empty() {
        return Err(AssemblyError::EmptyCraft);
    }
    let part_count = parts.len();
    let tank_count: usize = parts.iter().map(|part| part.resources.len()).sum();
    let engine_count: usize = parts.iter().map(|part| part.engines.len()).sum();
    let propellant_count: usize = parts
        .iter()
        .flat_map(|part| part.definition.engines.iter())
        .map(|engine| engine.propellants.len())
        .sum();
    let networked_propellants = parts
        .iter()
        .flat_map(|part| part.definition.engines.iter())
        .flat_map(|engine| engine.propellants.iter())
        .filter(|propellant| {
            densities
                .flow_mode(&propellant.name)
                .and_then(routing_from_resource_flow_mode)
                == Some(RoutingMode::Stack)
        })
        .map(|propellant| propellant.name.as_str())
        .collect::<BTreeSet<_>>();

    let resource_ids = ResourceIds::from_craft(craft);
    let mut vessel = VesselStore::with_capacity(part_count, 1);
    let mut resources = RoutedResources::with_capacity(part_count, tank_count, 0);
    let mut propulsion = Propulsion::with_capacity(engine_count, propellant_count);
    let mut engines = Vec::with_capacity(engine_count);
    let mut part_ids: Vec<Option<PartId>> = vec![None; part_count];
    let mut dry_mass = 0.0;
    let mut resource_mass = 0.0;

    for &file_index in order {
        if file_index >= part_count {
            return Err(AssemblyError::MissingParent { part: file_index });
        }
        let part = &parts[file_index];
        let part_id = match &part.attachment {
            None => {
                if part_ids.iter().any(Option::is_some) {
                    return Err(AssemblyError::MissingParent { part: file_index });
                }
                vessel
                    .insert_root(
                        part.fuel_cross_feed
                            .unwrap_or(part.definition.fuel_cross_feed),
                    )
                    .map_err(|_| AssemblyError::CoreRejected { part: file_index })?
                    .1
            }
            Some((parent_index, attachment)) => {
                let parent_id = part_ids.get(*parent_index).copied().flatten().ok_or(
                    AssemblyError::ParentNotBuilt {
                        part: file_index,
                        parent: *parent_index,
                    },
                )?;
                let core = match attachment {
                    Attachment::Surface
                        if part.resources.iter().any(|resource| {
                            networked_propellants.contains(resource.store.name.as_str())
                        }) =>
                    {
                        return Err(AssemblyError::SurfaceResourcePort { part: file_index });
                    }
                    Attachment::Surface => CoreAttachment {
                        kind: AttachmentKind::Surface,
                        crossfeed: true,
                    },
                    Attachment::Stack { parent, child } => {
                        check_stack_node(parts, *parent_index, parent.node, file_index)?;
                        check_stack_node(parts, file_index, child.node, file_index)?;
                        let parent_node = &parts[*parent_index].definition.nodes[parent.node];
                        let child_node = &parts[file_index].definition.nodes[child.node];
                        CoreAttachment {
                            kind: AttachmentKind::Stack {
                                parent_node: parent.node as u32,
                                child_node: child.node as u32,
                            },
                            crossfeed: parent_node.crossfeed && child_node.crossfeed,
                        }
                    }
                };
                vessel
                    .insert_child(
                        parent_id,
                        core,
                        part.fuel_cross_feed
                            .unwrap_or(part.definition.fuel_cross_feed),
                    )
                    .map_err(|_| AssemblyError::CoreRejected { part: file_index })?
            }
        };
        part_ids[file_index] = Some(part_id);

        let base_mass = part
            .definition
            .mass
            .ok_or(AssemblyError::MissingBaseMass { part: file_index })?;
        if !base_mass.is_finite() || base_mass < 0.0 || !part.module_mass.is_finite() {
            return Err(AssemblyError::InvalidMass { part: file_index });
        }
        if part.module_mass < 0.0 {
            return Err(AssemblyError::NegativeModuleMass { part: file_index });
        }
        dry_mass += base_mass + part.module_mass;

        for saved in &part.resources {
            let declared = part
                .definition
                .resources
                .iter()
                .any(|candidate| candidate.name == saved.store.name)
                || part
                    .definition
                    .module_resources
                    .iter()
                    .any(|name| name == &saved.store.name);
            if !declared {
                return Err(AssemblyError::MissingDefinitionResource {
                    part: file_index,
                    name: saved.store.name.clone(),
                });
            }
            let definition = part
                .definition
                .resources
                .iter()
                .find(|candidate| candidate.name == saved.store.name);
            if definition.is_some_and(|definition| {
                (definition.amount - saved.store.amount).abs() > 1e-9
                    || (definition.max_amount - saved.store.max_amount).abs() > 1e-9
            }) {
                return Err(AssemblyError::ResourceAmountMismatch {
                    part: file_index,
                    name: saved.store.name.clone(),
                });
            }
            let density =
                densities
                    .get(&saved.store.name)
                    .ok_or_else(|| AssemblyError::UnknownDensity {
                        name: saved.store.name.clone(),
                    })?;
            if !density.is_finite() || density < 0.0 {
                return Err(AssemblyError::InvalidDensity {
                    name: saved.store.name.clone(),
                });
            }
            resource_mass += saved.store.amount * density;
            let id = resource_ids.id_of(&saved.store.name).ok_or_else(|| {
                AssemblyError::MissingDefinitionResource {
                    part: file_index,
                    name: saved.store.name.clone(),
                }
            })?;
            let flow_mode = match saved.flow_mode {
                SavedFlowMode::None => FlowMode::None,
                SavedFlowMode::Out => FlowMode::Out,
                SavedFlowMode::In => FlowMode::In,
                SavedFlowMode::Both => FlowMode::Both,
            };
            let priority = part
                .inverse_stage
                .checked_mul(10)
                .and_then(|stage| stage.checked_add(part.resource_priority_offset))
                .ok_or(AssemblyError::InvalidResourcePriority { part: file_index })?;
            if !resources.insert(
                &vessel,
                part_id,
                id,
                PartResource {
                    amount: saved.store.amount,
                    max_amount: saved.store.max_amount,
                    flow_state: saved.flow_state,
                    flow_mode,
                },
                priority,
            ) {
                return Err(AssemblyError::CoreRejected { part: file_index });
            }
        }

        if part.engines.len() != part.definition.engines.len() {
            return Err(AssemblyError::EngineCountMismatch { part: file_index });
        }
        for (saved, definition) in part.engines.iter().zip(&part.definition.engines) {
            let (config, mixture) =
                engine_model(definition, densities).map_err(|kind| match kind {
                    EngineModelError::Propellants => {
                        AssemblyError::UnsupportedPropellants { part: file_index }
                    }
                    EngineModelError::IgnoreForIsp(name) => {
                        AssemblyError::UnsupportedPropellantFlag {
                            part: file_index,
                            name,
                        }
                    }
                    EngineModelError::PropellantFlowMode(name) => {
                        AssemblyError::UnsupportedPropellantFlowMode {
                            part: file_index,
                            name,
                        }
                    }
                    EngineModelError::UnknownDensity(name) => {
                        AssemblyError::UnknownDensity { name }
                    }
                    EngineModelError::InvalidDensity(name) => {
                        AssemblyError::InvalidDensity { name }
                    }
                    EngineModelError::UnknownFlowMode(name) => {
                        AssemblyError::UnsupportedResourceFlowMode {
                            part: file_index,
                            name,
                        }
                    }
                    EngineModelError::UnsupportedFlowMode(name) => {
                        AssemblyError::UnsupportedResourceFlowMode {
                            part: file_index,
                            name,
                        }
                    }
                    EngineModelError::MixedRoutingModes => {
                        AssemblyError::MixedRoutingModes { part: file_index }
                    }
                    EngineModelError::MissingVacuumIsp => {
                        AssemblyError::MissingVacuumIsp { part: file_index }
                    }
                    EngineModelError::Parameters => {
                        AssemblyError::InvalidEngineParameters { part: file_index }
                    }
                })?;
            let mut core_mixture = Vec::with_capacity(mixture.len());
            for component in &mixture {
                let resource_id = resource_ids.id_of(&component.name).ok_or_else(|| {
                    AssemblyError::MissingDefinitionResource {
                        part: file_index,
                        name: component.name.clone(),
                    }
                })?;
                core_mixture.push(Propellant {
                    resource_id,
                    mass_fraction: component.mass_fraction,
                    density: 1.0,
                    routing: component.routing,
                });
            }
            let id = propulsion
                .insert(&vessel, part_id, config, &core_mixture)
                .ok_or(AssemblyError::CoreRejected { part: file_index })?;
            engines.push(AssemblyEngine {
                part: file_index,
                id,
                max_thrust: definition.max_thrust,
                throttle_locked: definition.throttle_locked.unwrap_or(false),
                atmosphere_isp: definition.atmosphere_curve.clone(),
                enabled: saved.enabled,
                staging_enabled: saved.staging_enabled,
                thrust_percentage: saved.thrust_percentage,
                ignited: saved.ignited,
            });
        }
    }

    if !dry_mass.is_finite() || !resource_mass.is_finite() {
        return Err(AssemblyError::InvalidMass { part: 0 });
    }
    Ok(AssembledCraft {
        craft,
        vessel,
        resources,
        propulsion,
        engines,
        resource_ids,
        dry_mass,
        resource_mass,
    })
}

fn check_stack_node(
    parts: &[ksp_assets::craft::CraftPart<'_>],
    part_index: usize,
    node_index: usize,
    owner: usize,
) -> Result<(), AssemblyError> {
    if node_index >= parts[part_index].definition.nodes.len() {
        return Err(AssemblyError::MissingDefinitionNode {
            part: owner,
            node: node_index,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
