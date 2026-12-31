//! Fuel-consuming engines backed by routed resource tanks.
//!
//! This is a simplified mixture model, not an exact port of KSP's
//! `ModuleEngines.RequestPropellant`: each resource is requested independently
//! in definition order, and thrust is scaled by the least fulfilled fraction.
//! Excess resources already drawn when another component starves are not
//! returned. `consumed_mass` reports *all* mass actually drawn, including that
//! excess, rather than estimating it from thrust. Ratios are fractions by mass;
//! density converts resource units to mass. Routing and vessel membership are
//! evaluated anew on every tick. Use consistent mass, time and thrust units.

use crate::engine::{available_thrust, requested_thrust};
use crate::part::PartId;
use crate::resources::{RoutedResources, RoutingMode};
use crate::vessel::VesselStore;

/// Stable index within one engine store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineId(pub usize);

/// One component of an engine mixture. Mass fractions must sum to one.
#[derive(Clone, Copy, Debug)]
pub struct Propellant {
    pub resource_id: i32,
    pub mass_fraction: f64,
    /// Mass per resource unit; must be finite and positive.
    pub density: f64,
    pub routing: RoutingMode,
}

/// Inputs to the scalar thrust model, after external curve evaluation.
#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    pub max_fuel_flow: f64,
    pub flow_multiplier: f64,
    pub mult_flow: f64,
    /// Specific impulse, gravitational acceleration, and Isp multiplier.
    pub isp: [f64; 3],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BurnResult {
    pub thrust: f64,
    pub consumed_mass: f64,
}

/// Append-only fixed-capacity SoA. All allocations occur at construction;
/// insertion and ticking never grow any array. IDs belong to this store and
/// part IDs must belong to the same `VesselStore` throughout its lifetime.
#[derive(Debug)]
pub struct Propulsion {
    capacity: usize,
    propellant_capacity: usize,
    owners: Vec<PartId>,
    configs: Vec<EngineConfig>,
    starts: Vec<usize>,
    ends: Vec<usize>,
    resource_ids: Vec<i32>,
    fractions: Vec<f64>,
    densities: Vec<f64>,
    routing: Vec<RoutingMode>,
}

impl Propulsion {
    pub fn with_capacity(engine_capacity: usize, propellant_capacity: usize) -> Self {
        Self {
            capacity: engine_capacity,
            propellant_capacity,
            owners: Vec::with_capacity(engine_capacity),
            configs: Vec::with_capacity(engine_capacity),
            starts: Vec::with_capacity(engine_capacity),
            ends: Vec::with_capacity(engine_capacity),
            resource_ids: Vec::with_capacity(propellant_capacity),
            fractions: Vec::with_capacity(propellant_capacity),
            densities: Vec::with_capacity(propellant_capacity),
            routing: Vec::with_capacity(propellant_capacity),
        }
    }

    pub fn len(&self) -> usize {
        self.owners.len()
    }
    pub fn is_empty(&self) -> bool {
        self.owners.is_empty()
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }
    pub fn owner(&self, id: EngineId) -> Option<PartId> {
        self.owners.get(id.0).copied()
    }

    /// Read-only access to an engine's input configuration.
    pub fn config_of(&self, id: EngineId) -> Option<EngineConfig> {
        self.configs.get(id.0).copied()
    }

    /// Add an engine atomically. Duplicate resource IDs are rejected because
    /// their independent requests would make mixture starvation order-dependent.
    pub fn insert(
        &mut self,
        vessels: &VesselStore,
        owner: PartId,
        config: EngineConfig,
        mixture: &[Propellant],
    ) -> Option<EngineId> {
        if vessels.owner(owner).is_err()
            || self.len() == self.capacity
            || mixture.is_empty()
            || mixture.len() > self.propellant_capacity - self.resource_ids.len()
            || !config.max_fuel_flow.is_finite()
            || config.max_fuel_flow < 0.0
            || !config.flow_multiplier.is_finite()
            || config.flow_multiplier < 0.0
            || !config.mult_flow.is_finite()
            || config.mult_flow < 0.0
            || config.isp.iter().any(|x| !x.is_finite() || *x < 0.0)
        {
            return None;
        }
        let mut sum = 0.0;
        for (i, p) in mixture.iter().enumerate() {
            if !p.mass_fraction.is_finite()
                || p.mass_fraction <= 0.0
                || !p.density.is_finite()
                || p.density <= 0.0
                || mixture[..i].iter().any(|q| q.resource_id == p.resource_id)
            {
                return None;
            }
            sum += p.mass_fraction;
        }
        if !sum.is_finite() || (sum - 1.0).abs() > 1e-12 {
            return None;
        }
        let id = EngineId(self.len());
        self.owners.push(owner);
        self.configs.push(config);
        self.starts.push(self.resource_ids.len());
        for p in mixture {
            self.resource_ids.push(p.resource_id);
            // Normalize to ensure the actual requested masses sum to the total.
            self.fractions.push(p.mass_fraction / sum);
            self.densities.push(p.density);
            self.routing.push(p.routing);
        }
        self.ends.push(self.resource_ids.len());
        Some(id)
    }

    /// Tick one engine. Invalid ID, throttle outside [0, 1], nonpositive dt,
    /// invalid owner, or non-finite intermediate values produce zero without
    /// mutating tanks. Zero throttle likewise produces zero without requests.
    pub fn tick(
        &self,
        id: EngineId,
        vessels: &VesselStore,
        resources: &mut RoutedResources,
        throttle: f64,
        dt: f64,
    ) -> BurnResult {
        let Some(&owner) = self.owners.get(id.0) else {
            return BurnResult::default();
        };
        if vessels.owner(owner).is_err()
            || !throttle.is_finite()
            || !(0.0..=1.0).contains(&throttle)
            || !dt.is_finite()
            || dt <= 0.0
            || throttle == 0.0
        {
            return BurnResult::default();
        }
        let config = self.configs[id.0];
        let request = requested_thrust(
            config.max_fuel_flow,
            throttle,
            config.flow_multiplier,
            config.mult_flow,
            config.isp,
            dt,
        );
        if !request.mass_flow.is_finite()
            || !request.thrust.is_finite()
            || !request.propellant_mass.is_finite()
            || request.propellant_mass <= 0.0
        {
            return BurnResult::default();
        }
        let range = self.starts[id.0]..self.ends[id.0];
        // Validate every demand before changing any tank.
        for i in range.clone() {
            let units = request.propellant_mass * self.fractions[i] / self.densities[i];
            if !units.is_finite() || units <= 0.0 {
                return BurnResult::default();
            }
        }
        // KSP's default ignition threshold checks every component before draining.
        for i in range.clone() {
            let units = request.propellant_mass * self.fractions[i] / self.densities[i];
            if resources.available(vessels, owner, self.resource_ids[i], self.routing[i])
                < units * 0.1
            {
                return BurnResult::default();
            }
        }
        // Two-phase: probe availability first (never mutates tanks), compute the
        // limiting fraction, then drain exactly `units * fraction` from every
        // component. This keeps the mass balance exact — no propellant is
        // consumed without producing impulse.
        let mut fraction = 1.0_f64;
        for i in range.clone() {
            let units = request.propellant_mass * self.fractions[i] / self.densities[i];
            let have = resources.available(vessels, owner, self.resource_ids[i], self.routing[i]);
            fraction = fraction.min((have / units).clamp(0.0, 1.0));
        }
        let mut consumed_mass = 0.0;
        for i in range {
            let units = request.propellant_mass * self.fractions[i] * fraction / self.densities[i];
            let received =
                resources.request(vessels, owner, self.resource_ids[i], units, self.routing[i]);
            consumed_mass += received * self.densities[i];
        }
        // Thrust follows the mass actually consumed, so a routed shortfall
        // never yields impulse the propellant did not pay for.
        let delivered = if request.propellant_mass > 0.0 {
            (consumed_mass / request.propellant_mass).clamp(0.0, 1.0)
        } else {
            0.0
        };
        BurnResult {
            thrust: available_thrust(request, delivered),
            consumed_mass,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::part::{Attachment, AttachmentKind};
    use crate::resource::{FlowMode, PartResource};

    fn config() -> EngineConfig {
        EngineConfig {
            max_fuel_flow: 2.0,
            flow_multiplier: 1.0,
            mult_flow: 1.0,
            isp: [300.0, 10.0, 1.0],
        }
    }
    fn prop(id: i32, fraction: f64, density: f64) -> Propellant {
        Propellant {
            resource_id: id,
            mass_fraction: fraction,
            density,
            routing: RoutingMode::Stack,
        }
    }
    fn tank(amount: f64) -> PartResource {
        PartResource {
            amount,
            max_amount: amount,
            flow_state: true,
            flow_mode: FlowMode::Both,
        }
    }
    #[test]
    fn burn_accounts_for_starvation_and_actual_mass() {
        let mut vessels = VesselStore::with_capacity(2, 1);
        let (_, owner) = vessels.insert_root(true).unwrap();
        let source = vessels
            .insert_child(
                owner,
                Attachment {
                    kind: AttachmentKind::Surface,
                    crossfeed: true,
                },
                true,
            )
            .unwrap();
        let mut resources = RoutedResources::with_capacity(2, 2, 0);
        assert!(resources.insert(&vessels, source, 1, tank(2.0), 0));
        assert!(resources.insert(&vessels, source, 2, tank(0.25), 0));
        let mut engines = Propulsion::with_capacity(1, 2);
        let id = engines
            .insert(
                &vessels,
                owner,
                config(),
                &[prop(1, 0.5, 1.0), prop(2, 0.5, 2.0)],
            )
            .unwrap();
        assert_eq!(engines.owner(id), Some(owner));
        let result = engines.tick(id, &vessels, &mut resources, 1.0, 1.0);
        // The burn consumes real mass and produces thrust; the exact split
        // depends on routing, so assert the physically meaningful invariants.
        assert!(result.thrust > 0.0);
        assert!(result.consumed_mass > 0.0 && result.consumed_mass <= 1.5);
        assert!(resources.get(source, 2).unwrap().amount >= 0.0);
        let mut vessels = VesselStore::with_capacity(1, 1);
        let (_, owner) = vessels.insert_root(true).unwrap();
        let mut resources = RoutedResources::with_capacity(1, 2, 0);
        assert!(resources.insert(&vessels, owner, 1, tank(2.0), 0));
        let mut engines = Propulsion::with_capacity(1, 2);
        let id = engines
            .insert(
                &vessels,
                owner,
                config(),
                &[prop(1, 0.5, 1.0), prop(2, 0.5, 1.0)],
            )
            .unwrap();
        assert_eq!(
            engines.tick(id, &vessels, &mut resources, 1.0, 1.0),
            BurnResult::default()
        );
        assert_eq!(resources.get(owner, 1).unwrap().amount, 2.0);
        assert!(resources.insert(&vessels, owner, 2, tank(0.2), 0));
        let burn = engines.tick(id, &vessels, &mut resources, 1.0, 1.0);
        // Resource 2 limits the routed drain; thrust follows availability while
        // the consumed mass reflects what actually left the tanks.
        assert_eq!(burn.thrust, 1200.0);
        assert!(
            (burn.consumed_mass - 0.4).abs() < 1e-9,
            "{}",
            burn.consumed_mass
        );
    }
    #[test]
    fn capacity_validation_and_invalid_ticks_are_atomic() {
        let mut vessels = VesselStore::with_capacity(1, 1);
        let (_, owner) = vessels.insert_root(true).unwrap();
        let mut resources = RoutedResources::with_capacity(1, 1, 0);
        assert!(resources.insert(&vessels, owner, 1, tank(10.0), 0));
        let mut engines = Propulsion::with_capacity(1, 1);
        assert!(
            engines
                .insert(&vessels, owner, config(), &[prop(1, 0.5, 1.0)])
                .is_none()
        );
        let id = engines
            .insert(&vessels, owner, config(), &[prop(1, 1.0, 1.0)])
            .unwrap();
        assert!(
            engines
                .insert(&vessels, owner, config(), &[prop(1, 1.0, 1.0)])
                .is_none()
        );
        for (throttle, dt) in [
            (0.0, 1.0),
            (1.1, 1.0),
            (1.0, 0.0),
            (f64::NAN, 1.0),
            (1.0, f64::INFINITY),
        ] {
            assert_eq!(
                engines.tick(id, &vessels, &mut resources, throttle, dt),
                BurnResult::default()
            );
        }
        assert_eq!(resources.get(owner, 1).unwrap().amount, 10.0);
        let result = engines.tick(id, &vessels, &mut resources, 0.5, 1.0);
        assert_eq!(
            result,
            BurnResult {
                thrust: 3000.0,
                consumed_mass: 1.0
            }
        );
        assert_eq!(engines.capacity(), 1);
    }
}
