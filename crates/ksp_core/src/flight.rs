//! Fixed-step rigid-vessel integration and bounded single-vessel powered ticks.
//! This is not a complete SAS, RCS, staging, or KSP flight simulation.
//!
//! Positions, velocities, and forces are in world coordinates relative to a
//! fixed point-mass gravity source at the origin. Orientation is a unit
//! quaternion `[w, x, y, z]` rotating body coordinates into world coordinates.
//! Angular velocity, torque, and diagonal inertia are in body coordinates.
//! Use consistent units throughout.

/// Initial or sampled rigid-body state. Inertia components must be positive.
#[derive(Clone, Copy, Debug)]
pub struct VesselState {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub orientation: [f64; 4],
    pub angular_velocity: [f64; 3],
    pub inertia: [f64; 3],
}

/// Constant world force, body torque, and positive mass for one timestep.
#[derive(Clone, Copy, Debug)]
pub struct TickInput {
    pub force: [f64; 3],
    pub torque: [f64; 3],
    pub mass: f64,
}

/// Preallocated, dense structure-of-arrays storage. Indices remain stable.
#[derive(Debug)]
pub struct Vessels {
    position: [Vec<f64>; 3],
    velocity: [Vec<f64>; 3],
    orientation: [Vec<f64>; 4],
    angular_velocity: [Vec<f64>; 3],
    inertia: [Vec<f64>; 3],
    capacity: usize,
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

fn normalize(q: [f64; 4]) -> [f64; 4] {
    let n = q.iter().map(|x| x * x).sum::<f64>().sqrt();
    assert!(n.is_finite() && n > 0.0, "invalid quaternion");
    q.map(|x| x / n)
}

impl Vessels {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            position: std::array::from_fn(|_| Vec::with_capacity(capacity)),
            velocity: std::array::from_fn(|_| Vec::with_capacity(capacity)),
            orientation: std::array::from_fn(|_| Vec::with_capacity(capacity)),
            angular_velocity: std::array::from_fn(|_| Vec::with_capacity(capacity)),
            inertia: std::array::from_fn(|_| Vec::with_capacity(capacity)),
            capacity,
        }
    }

    pub fn len(&self) -> usize {
        self.position[0].len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Adds a state without reallocating. Returns a typed error when capacity
    /// is exhausted or when the state contains non-finite / non-positive
    /// values; the previous authoritative state is left unchanged.
    pub fn add(&mut self, state: VesselState) -> Result<usize, crate::vessel::VesselError> {
        if self.len() >= self.capacity {
            return Err(crate::vessel::VesselError::VesselCapacityExceeded);
        }
        if !finite(&state.position) || !finite(&state.velocity) || !finite(&state.orientation) {
            return Err(crate::vessel::VesselError::InvalidState(
                "position, velocity and orientation must be finite",
            ));
        }
        if !finite(&state.angular_velocity) {
            return Err(crate::vessel::VesselError::InvalidState(
                "angular velocity must be finite",
            ));
        }
        if !state.inertia.iter().all(|x| x.is_finite() && *x > 0.0) {
            return Err(crate::vessel::VesselError::InvalidState(
                "inertia components must be finite and positive",
            ));
        }
        let norm = state.orientation.iter().map(|x| x * x).sum::<f64>().sqrt();
        if !(norm.is_finite() && norm > 0.0) {
            return Err(crate::vessel::VesselError::InvalidState(
                "orientation quaternion must be non-zero and finite",
            ));
        }
        let q = normalize(state.orientation);
        let index = self.len();
        for axis in 0..3 {
            self.position[axis].push(state.position[axis]);
            self.velocity[axis].push(state.velocity[axis]);
            self.angular_velocity[axis].push(state.angular_velocity[axis]);
            self.inertia[axis].push(state.inertia[axis]);
        }
        for (axis, value) in q.into_iter().enumerate() {
            self.orientation[axis].push(value);
        }
        Ok(index)
    }

    pub fn state(&self, index: usize) -> VesselState {
        VesselState {
            position: std::array::from_fn(|a| self.position[a][index]),
            velocity: std::array::from_fn(|a| self.velocity[a][index]),
            orientation: std::array::from_fn(|a| self.orientation[a][index]),
            angular_velocity: std::array::from_fn(|a| self.angular_velocity[a][index]),
            inertia: std::array::from_fn(|a| self.inertia[a][index]),
        }
    }

    /// Adds an instantaneous velocity change to one vessel, in place, without
    /// touching position or orientation. Used to apply the rocket-equation
    /// impulse so it is not double-counted by the force integrator.
    pub fn apply_delta_v(&mut self, index: usize, delta_v: [f64; 3]) {
        for (axis, dv) in delta_v.iter().enumerate() {
            self.velocity[axis][index] += dv;
        }
    }
}

fn acceleration(position: [f64; 3], force: [f64; 3], mass: f64, mu: f64) -> [f64; 3] {
    if mu == 0.0 {
        return force.map(|f| f / mass);
    }
    let r2 = position.iter().map(|x| x * x).sum::<f64>();
    assert!(
        r2.is_finite() && r2 > 0.0,
        "invalid distance from gravity source"
    );
    let factor = -mu / r2 / r2.sqrt();
    std::array::from_fn(|a| position[a] * factor + force[a] / mass)
}

fn angular_acceleration(w: [f64; 3], inertia: [f64; 3], torque: [f64; 3]) -> [f64; 3] {
    let momentum = std::array::from_fn::<_, 3, _>(|a| inertia[a] * w[a]);
    let cross = [
        w[1] * momentum[2] - w[2] * momentum[1],
        w[2] * momentum[0] - w[0] * momentum[2],
        w[0] * momentum[1] - w[1] * momentum[0],
    ];
    std::array::from_fn(|a| (torque[a] - cross[a]) / inertia[a])
}

/// Fixed timestep integrator. Translation uses velocity Verlet; rotation uses
/// explicit midpoint for Euler's rigid-body equation and a body-frame quaternion
/// exponential at midpoint angular velocity. Inputs are held constant per tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightError {
    InvalidTimestep,
    InvalidGravityParameter,
    InputCountMismatch { vessels: usize, inputs: usize },
    InvalidTickInput { index: usize },
    InvalidVesselState { index: usize },
    SingularGravityPosition { index: usize },
}

#[derive(Clone, Copy, Debug)]
pub struct FlightIntegrator {
    dt: f64,
    mu: f64,
}

impl FlightIntegrator {
    pub fn new(dt: f64, mu: f64) -> Result<Self, FlightError> {
        if !dt.is_finite() || dt <= 0.0 {
            return Err(FlightError::InvalidTimestep);
        }
        if !mu.is_finite() || mu < 0.0 {
            return Err(FlightError::InvalidGravityParameter);
        }
        Ok(Self { dt, mu })
    }

    pub fn timestep(&self) -> f64 {
        self.dt
    }

    /// Advances every vessel once without allocation. Validates all inputs and
    /// gravity positions before mutating any vessel state.
    pub fn tick(&self, vessels: &mut Vessels, inputs: &[TickInput]) -> Result<(), FlightError> {
        if vessels.len() != inputs.len() {
            return Err(FlightError::InputCountMismatch {
                vessels: vessels.len(),
                inputs: inputs.len(),
            });
        }
        for (index, input) in inputs.iter().enumerate() {
            if !input.mass.is_finite()
                || input.mass <= 0.0
                || !finite(&input.force)
                || !finite(&input.torque)
            {
                return Err(FlightError::InvalidTickInput { index });
            }
            let state = vessels.state(index);
            if !finite(&state.position) {
                return Err(FlightError::InvalidVesselState { index });
            }
            if self.mu > 0.0 && state.position.iter().map(|x| x * x).sum::<f64>() <= 0.0 {
                return Err(FlightError::SingularGravityPosition { index });
            }
        }
        let dt = self.dt;
        for (i, input) in inputs.iter().enumerate() {
            let state = vessels.state(i);
            let a0 = acceleration(state.position, input.force, input.mass, self.mu);
            let position = std::array::from_fn(|a| {
                state.position[a] + state.velocity[a] * dt + 0.5 * a0[a] * dt * dt
            });
            let a1 = acceleration(position, input.force, input.mass, self.mu);
            let alpha = angular_acceleration(state.angular_velocity, state.inertia, input.torque);
            let midpoint = std::array::from_fn(|a| state.angular_velocity[a] + 0.5 * dt * alpha[a]);
            let alpha_mid = angular_acceleration(midpoint, state.inertia, input.torque);
            let speed = midpoint.iter().map(|x| x * x).sum::<f64>().sqrt();
            let half_angle = 0.5 * speed * dt;
            let scale = if speed == 0.0 {
                0.5 * dt
            } else {
                half_angle.sin() / speed
            };
            let [w, x, y, z] = state.orientation;
            let [a, b, c] = midpoint.map(|v| v * scale);
            let d = half_angle.cos();
            let q = normalize([
                w * d - x * a - y * b - z * c,
                w * a + x * d + y * c - z * b,
                w * b - x * c + y * d + z * a,
                w * c + x * b - y * a + z * d,
            ]);
            for axis in 0..3 {
                vessels.position[axis][i] = position[axis];
                vessels.velocity[axis][i] = state.velocity[axis] + 0.5 * (a0[axis] + a1[axis]) * dt;
                vessels.angular_velocity[axis][i] =
                    state.angular_velocity[axis] + dt * alpha_mid[axis];
            }
            for (axis, value) in q.into_iter().enumerate() {
                vessels.orientation[axis][i] = value;
            }
        }
        Ok(())
    }
}

/// A single engine's fixed body-frame thrust direction and throttle.
#[derive(Clone, Copy, Debug)]
pub struct PoweredEngine {
    pub id: crate::propulsion::EngineId,
    pub throttle: f64,
    /// Unit vector in body coordinates, pointing in the direction of force.
    pub direction: [f64; 3],
}

/// Optional reaction-wheel attitude hold, with a world-frame target orientation.
pub struct WheelHold<'a> {
    pub controller: &'a mut crate::autopilot::AttitudeHold,
    pub target: [f64; 4],
    pub limits: [f64; 3],
}

/// Optional RCS for the wheel hold's unfulfilled torque. All nozzles share one
/// requester and propellant; commands are caller-owned scratch and receive actual
/// time-averaged throttles. `mass_per_impulse` is mass per newton-second.
pub struct RcsActuation<'a> {
    pub requester: crate::part::PartId,
    pub resource_id: i32,
    pub routing: crate::resources::RoutingMode,
    pub density: f64,
    pub mass_per_impulse: f64,
    pub nozzles: &'a [crate::autopilot::Nozzle],
    pub commands: &'a mut [f64],
}

/// Advance one rigid body and one engine without allocation.
///
/// `body` must contain exactly one state, corresponding to `vessel`. Mass is
/// the caller-maintained total wet mass, including all resources; it must remain
/// strictly positive after every possible burn. The caller must keep it in sync
/// with external resource transfers and changes in vessel membership. The engine
/// must belong to this vessel, and all stores must use the same part IDs.
///
/// Propulsion is evaluated first, including its mixture-starvation semantics;
/// its actual consumed mass is subtracted. Thrust is averaged over the full step
/// and rotated using the orientation at its start. Translation uses the average
/// of initial and final mass; inertia is held fixed. No engine offset torque,
/// staging, RCS, wheel momentum or electrical consumption is modeled. Wheel
/// controller history should be reset by the caller when changing modes.
/// Invalid explicit arguments return [`PoweredTickError`] before any tick state
/// is mutated. Runtime failures after a burn starts can still leave resources,
/// mass, body state, outputs, controller history or RCS commands partially
/// updated; ticks are not fully transactional.
#[allow(clippy::too_many_arguments)]
pub fn powered_tick(
    integrator: &FlightIntegrator,
    body: &mut Vessels,
    vessel: crate::vessel::VesselId,
    store: &crate::vessel::VesselStore,
    resources: &mut crate::resources::RoutedResources,
    propulsion: &crate::propulsion::Propulsion,
    engine: PoweredEngine,
    mass: &mut f64,
    hold: Option<WheelHold<'_>>,
) -> Result<crate::propulsion::BurnResult, PoweredTickError> {
    Ok(powered_tick_with_rcs(
        integrator, body, vessel, store, resources, propulsion, engine, mass, hold, None,
    )?
    .0)
}

/// Like [`powered_tick`], but optionally allocates the wheel hold's residual
/// torque to RCS. Returns the engine burn and actual RCS body-frame wrench.
/// Without hold, RCS commands are zero. The engine consumes first, so shared
/// propellant is order-dependent. RCS uses one common density and impulse cost,
/// uniformly scales all commands on starvation, and has no ignition threshold.
/// Allocation is greedy and may produce translation; force is rotated at the
/// start of the step. No plume, torque balancing, or controller anti-windup for
/// actuator starvation is modeled. As with `powered_tick`, ticks are not atomic.
#[allow(clippy::too_many_arguments)]
pub fn powered_tick_with_rcs(
    integrator: &FlightIntegrator,
    body: &mut Vessels,
    vessel: crate::vessel::VesselId,
    store: &crate::vessel::VesselStore,
    resources: &mut crate::resources::RoutedResources,
    propulsion: &crate::propulsion::Propulsion,
    engine: PoweredEngine,
    mass: &mut f64,
    hold: Option<WheelHold<'_>>,
    rcs: Option<RcsActuation<'_>>,
) -> Result<(crate::propulsion::BurnResult, crate::autopilot::Wrench), PoweredTickError> {
    let mut burns = [crate::propulsion::BurnResult::default()];
    let wrench = try_powered_tick_multiple(
        integrator,
        body,
        vessel,
        store,
        resources,
        propulsion,
        &[engine],
        &mut burns,
        mass,
        hold,
        rcs,
    )?;
    Ok((burns[0], wrench))
}

/// Explicit powered-tick arguments that failed preflight validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoweredTickError {
    BodyShape { vessels: usize },
    OutputShape { engines: usize, burns: usize },
    InvalidMass,
    DuplicateEngine { index: usize },
    InvalidThrottle { index: usize },
    InvalidDirection { index: usize },
    InvalidEngine { index: usize },
    EngineOwnership { index: usize },
    InvalidHoldTarget,
    InvalidHoldLimits,
    InvalidRcsRequester,
    InvalidRcsParameters,
    RcsShape { nozzles: usize, commands: usize },
    InvalidNozzle { index: usize },
}

/// Advance one vessel once with any number of engines, wheel hold, and optional RCS.
/// `burns` must have exactly the same length and order as `engines`. IDs must be
/// unique. All explicit arguments are validated before any burn; engines then
/// consume resources sequentially in slice order, followed by RCS. Empty slices
/// are permitted. The mass, coordinate, actuator and modeling limitations of
/// [`powered_tick_with_rcs`] apply. No allocation is performed by this function.
///
/// Explicit argument validation completes before any mutation. This does not
/// make execution transactional: runtime arithmetic or routing failures after
/// the first engine burn can leave resources, mass, outputs, controller history
/// or commands partially updated.
#[allow(clippy::too_many_arguments)]
pub fn try_powered_tick_multiple(
    integrator: &FlightIntegrator,
    body: &mut Vessels,
    vessel: crate::vessel::VesselId,
    store: &crate::vessel::VesselStore,
    resources: &mut crate::resources::RoutedResources,
    propulsion: &crate::propulsion::Propulsion,
    engines: &[PoweredEngine],
    burns: &mut [crate::propulsion::BurnResult],
    mass: &mut f64,
    hold: Option<WheelHold<'_>>,
    rcs: Option<RcsActuation<'_>>,
) -> Result<crate::autopilot::Wrench, PoweredTickError> {
    if body.len() != 1 {
        return Err(PoweredTickError::BodyShape {
            vessels: body.len(),
        });
    }
    if engines.len() != burns.len() {
        return Err(PoweredTickError::OutputShape {
            engines: engines.len(),
            burns: burns.len(),
        });
    }
    if !mass.is_finite() || *mass <= 0.0 {
        return Err(PoweredTickError::InvalidMass);
    }
    for (index, engine) in engines.iter().enumerate() {
        if engines[..index].iter().any(|other| other.id == engine.id) {
            return Err(PoweredTickError::DuplicateEngine { index });
        }
        if !engine.throttle.is_finite() || !(0.0..=1.0).contains(&engine.throttle) {
            return Err(PoweredTickError::InvalidThrottle { index });
        }
        if !finite(&engine.direction) {
            return Err(PoweredTickError::InvalidDirection { index });
        }
        let norm2 = engine.direction.iter().map(|x| x * x).sum::<f64>();
        if !norm2.is_finite() || (norm2 - 1.0).abs() >= 1e-10 {
            return Err(PoweredTickError::InvalidDirection { index });
        }
        let Some(owner) = propulsion.owner(engine.id) else {
            return Err(PoweredTickError::InvalidEngine { index });
        };
        if store.owner(owner) != Ok(vessel) {
            return Err(PoweredTickError::EngineOwnership { index });
        }
    }
    let state = body.state(0);
    if let Some(ref h) = hold {
        if !finite(&h.target) || !h.target.iter().any(|x| *x != 0.0) {
            return Err(PoweredTickError::InvalidHoldTarget);
        }
        if !h.limits.iter().all(|x| x.is_finite() && *x >= 0.0) {
            return Err(PoweredTickError::InvalidHoldLimits);
        }
    }
    if let Some(ref r) = rcs {
        if store.owner(r.requester) != Ok(vessel) {
            return Err(PoweredTickError::InvalidRcsRequester);
        }
        if !r.density.is_finite()
            || r.density <= 0.0
            || !r.mass_per_impulse.is_finite()
            || r.mass_per_impulse <= 0.0
        {
            return Err(PoweredTickError::InvalidRcsParameters);
        }
        if r.nozzles.len() != r.commands.len() {
            return Err(PoweredTickError::RcsShape {
                nozzles: r.nozzles.len(),
                commands: r.commands.len(),
            });
        }
        for (index, n) in r.nozzles.iter().enumerate() {
            if !finite(&n.position)
                || !finite(&n.direction)
                || !n.direction.iter().any(|x| *x != 0.0)
                || !n.max_force.is_finite()
                || n.max_force < 0.0
            {
                return Err(PoweredTickError::InvalidNozzle { index });
            }
        }
    }
    let initial_mass = *mass;
    let [w, x, y, z] = state.orientation;
    let mut engine_delta_v = [0.0; 3];
    for (engine, output) in engines.iter().zip(burns.iter_mut()) {
        let burn = propulsion.tick(
            engine.id,
            store,
            resources,
            engine.throttle,
            integrator.timestep(),
        );
        *output = burn;
        // Rocket equation: Δv = ve * ln(m0/m1) over this engine's own burn,
        // applied directly to velocity so the force integrator does not
        // re-integrate it. exhaust velocity is thrust / mass flow.
        let burn_mass = burn.consumed_mass.min(*mass);
        if burn.thrust > 0.0 && burn.consumed_mass > 0.0 && burn_mass > 0.0 {
            let exhaust_velocity = burn.thrust * integrator.timestep() / burn.consumed_mass;
            let m1 = *mass - burn_mass;
            if m1 > 0.0 {
                let delta_v = exhaust_velocity * (*mass / m1).ln();
                let [a, b, c] = engine.direction;
                // q * [0, direction] * conjugate(q).
                let t = [
                    2.0 * (y * c - z * b),
                    2.0 * (z * a - x * c),
                    2.0 * (x * b - y * a),
                ];
                let direction = [
                    a + w * t[0] + y * t[2] - z * t[1],
                    b + w * t[1] + z * t[0] - x * t[2],
                    c + w * t[2] + x * t[1] - y * t[0],
                ];
                for i in 0..3 {
                    engine_delta_v[i] += direction[i] * delta_v;
                }
            }
        }
        *mass = (*mass - burn.consumed_mass).max(f64::MIN_POSITIVE);
    }
    let (wheel, residual) = if let Some(h) = hold {
        let requested = h.controller.update(
            state.orientation,
            h.target,
            state.angular_velocity,
            integrator.timestep(),
        );
        crate::autopilot::reaction_wheels(requested, h.limits)
    } else {
        ([0.0; 3], [0.0; 3])
    };
    let mut wrench = crate::autopilot::Wrench::default();
    if let Some(r) = rcs {
        wrench = crate::autopilot::allocate_rcs(residual, r.nozzles, r.commands);
        let total_force: f64 = r
            .nozzles
            .iter()
            .zip(r.commands.iter())
            .map(|(n, command)| n.max_force * command)
            .sum();
        let demand = total_force * integrator.timestep() * r.mass_per_impulse / r.density;
        assert!(
            demand.is_finite() && demand >= 0.0 && finite(&wrench.force) && finite(&wrench.torque),
            "invalid RCS demand or wrench"
        );
        let received = if demand > 0.0 {
            resources.request(store, r.requester, r.resource_id, demand, r.routing)
        } else {
            0.0
        };
        let fraction = if demand > 0.0 {
            (received / demand).clamp(0.0, 1.0)
        } else {
            0.0
        };
        for command in r.commands.iter_mut() {
            *command *= fraction;
        }
        wrench.force = wrench.force.map(|v| v * fraction);
        wrench.torque = wrench.torque.map(|v| v * fraction);
        *mass = (*mass - received * r.density).max(f64::MIN_POSITIVE);
    }
    let [a, b, c] = wrench.force;
    let t = [
        2.0 * (y * c - z * b),
        2.0 * (z * a - x * c),
        2.0 * (x * b - y * a),
    ];
    let rcs_world = [
        a + w * t[0] + y * t[2] - z * t[1],
        b + w * t[1] + z * t[0] - x * t[2],
        c + w * t[2] + x * t[1] - y * t[0],
    ];
    // Apply the engine Δv directly, then integrate only RCS/gravity forces so
    // the rocket-equation impulse is not double-counted.
    body.apply_delta_v(0, engine_delta_v);
    integrator
        .tick(
            body,
            &[TickInput {
                force: rcs_world,
                torque: std::array::from_fn(|i| wheel[i] + wrench.torque[i]),
                mass: initial_mass,
            }],
        )
        .expect("validated powered tick input must integrate");
    Ok(wrench)
}

/// Fallible powered tick with a compatibility name retained for existing callers.
#[allow(clippy::too_many_arguments)]
pub fn powered_tick_multiple(
    integrator: &FlightIntegrator,
    body: &mut Vessels,
    vessel: crate::vessel::VesselId,
    store: &crate::vessel::VesselStore,
    resources: &mut crate::resources::RoutedResources,
    propulsion: &crate::propulsion::Propulsion,
    engines: &[PoweredEngine],
    burns: &mut [crate::propulsion::BurnResult],
    mass: &mut f64,
    hold: Option<WheelHold<'_>>,
    rcs: Option<RcsActuation<'_>>,
) -> Result<crate::autopilot::Wrench, PoweredTickError> {
    try_powered_tick_multiple(
        integrator, body, vessel, store, resources, propulsion, engines, burns, mass, hold, rcs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> VesselState {
        VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        }
    }
    fn input() -> TickInput {
        TickInput {
            force: [0.0; 3],
            torque: [0.0; 3],
            mass: 1.0,
        }
    }
    fn near(a: f64, b: f64, tolerance: f64) {
        assert!((a - b).abs() < tolerance, "{a} != {b}");
    }

    #[test]
    fn powered_tick_exhaustion_direction_and_gravity() {
        use crate::propulsion::{EngineConfig, Propellant, Propulsion};
        use crate::resource::{FlowMode, PartResource};
        use crate::resources::{RoutedResources, RoutingMode};
        use crate::vessel::VesselStore;

        let mut store = VesselStore::with_capacity(1, 1);
        let (vessel, root) = store.insert_root(true).unwrap();
        let mut resources = RoutedResources::with_capacity(1, 1, 0);
        assert!(resources.insert(
            &store,
            root,
            1,
            PartResource {
                amount: 1.5,
                max_amount: 1.5,
                flow_state: true,
                flow_mode: FlowMode::Both,
            },
            0
        ));
        let mut propulsion = Propulsion::with_capacity(1, 1);
        let id = propulsion
            .insert(
                &store,
                root,
                EngineConfig {
                    max_fuel_flow: 1.0,
                    flow_multiplier: 1.0,
                    mult_flow: 1.0,
                    isp: [1.0, 1.0, 1.0],
                },
                &[Propellant {
                    resource_id: 1,
                    mass_fraction: 1.0,
                    density: 1.0,
                    routing: RoutingMode::Local,
                }],
            )
            .unwrap();
        let engine = PoweredEngine {
            id,
            throttle: 1.0,
            direction: [1.0, 0.0, 0.0],
        };
        let mut body = Vessels::with_capacity(1);
        let mut initial = state();
        initial.position = [10.0, 0.0, 0.0];
        initial.orientation = [0.5_f64.sqrt(), 0.0, 0.0, 0.5_f64.sqrt()];
        body.add(initial).unwrap();
        let integrator = FlightIntegrator::new(1.0, 1.0).unwrap();
        let mut mass = 3.5;
        let first = powered_tick(
            &integrator,
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            engine,
            &mut mass,
            None,
        )
        .unwrap();
        near(first.thrust, 1.0, 1e-12);
        near(mass, 2.5, 1e-12);
        // Rocket equation: dv = ve * ln(m0/m1) = 1 * ln(3.5/2.5).
        near(body.state(0).velocity[1], (3.5_f64 / 2.5).ln(), 0.001);
        assert!(body.state(0).velocity[0] < 0.0);
        let second = powered_tick(
            &integrator,
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            engine,
            &mut mass,
            None,
        )
        .unwrap();
        near(second.thrust, 0.5, 1e-12);
        near(mass, 2.0, 1e-12);
        let third = powered_tick(
            &integrator,
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            engine,
            &mut mass,
            None,
        )
        .unwrap();
        near(third.thrust, 0.0, 1e-12);
        near(resources.get(root, 1).unwrap().amount, 0.0, 1e-12);
        near(mass, 2.0, 1e-12);
    }

    #[test]
    fn rcs_rotates_force_and_scales_starvation() {
        use crate::autopilot::{AttitudeHold, Nozzle};
        use crate::propulsion::{EngineConfig, Propellant, Propulsion};
        use crate::resource::{FlowMode, PartResource};
        use crate::resources::{RoutedResources, RoutingMode};
        use crate::vessel::VesselStore;
        let mut store = VesselStore::with_capacity(1, 1);
        let (vessel, root) = store.insert_root(true).unwrap();
        let mut resources = RoutedResources::with_capacity(1, 1, 0);
        assert!(resources.insert(
            &store,
            root,
            1,
            PartResource {
                amount: 0.5,
                max_amount: 0.5,
                flow_state: true,
                flow_mode: FlowMode::Both
            },
            0
        ));
        let mut propulsion = Propulsion::with_capacity(1, 1);
        let id = propulsion
            .insert(
                &store,
                root,
                EngineConfig {
                    max_fuel_flow: 1.0,
                    flow_multiplier: 1.0,
                    mult_flow: 1.0,
                    isp: [1.0; 3],
                },
                &[Propellant {
                    resource_id: 1,
                    mass_fraction: 1.0,
                    density: 1.0,
                    routing: RoutingMode::Local,
                }],
            )
            .unwrap();
        let mut body = Vessels::with_capacity(1);
        let mut initial = state();
        initial.orientation = [0.5_f64.sqrt(), 0.0, 0.0, 0.5_f64.sqrt()];
        body.add(initial).unwrap();
        let mut controller = AttitudeHold::new([1.0; 3], [0.0; 3], [0.0; 3], [10.0; 3]);
        let nozzles = [Nozzle {
            position: [1.0, 0.0, 0.0],
            direction: [0.0, 1.0, 0.0],
            max_force: 2.0,
        }];
        let mut commands = [0.0];
        let mut mass = 2.0;
        let (_, wrench) = powered_tick_with_rcs(
            &FlightIntegrator::new(1.0, 0.0).unwrap(),
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            PoweredEngine {
                id,
                throttle: 0.0,
                direction: [1.0, 0.0, 0.0],
            },
            &mut mass,
            Some(WheelHold {
                controller: &mut controller,
                target: [0.0, 0.0, 0.0, 1.0],
                limits: [0.0; 3],
            }),
            Some(RcsActuation {
                requester: root,
                resource_id: 1,
                routing: RoutingMode::Local,
                density: 1.0,
                mass_per_impulse: 1.0,
                nozzles: &nozzles,
                commands: &mut commands,
            }),
        )
        .unwrap();
        near(wrench.force[1], 0.5, 1e-12);
        near(wrench.torque[2], 0.5, 1e-12);
        near(commands[0], 0.25, 1e-12);
        // Throttle is zero, so no rocket-equation term; RCS force uses the
        // initial mass directly.
        near(body.state(0).velocity[0], -0.5 / 2.0, 1e-12);
        near(body.state(0).angular_velocity[2], 0.5, 1e-12);
        near(mass, 1.5, 1e-12);
        near(resources.get(root, 1).unwrap().amount, 0.0, 1e-12);
    }

    #[test]
    fn multiple_engines_deplete_in_order_and_integrate_once() {
        use crate::propulsion::{BurnResult, EngineConfig, Propellant, Propulsion};
        use crate::resource::{FlowMode, PartResource};
        use crate::resources::{RoutedResources, RoutingMode};
        use crate::vessel::VesselStore;
        let mut store = VesselStore::with_capacity(1, 1);
        let (vessel, root) = store.insert_root(true).unwrap();
        let mut resources = RoutedResources::with_capacity(1, 1, 0);
        assert!(resources.insert(
            &store,
            root,
            1,
            PartResource {
                amount: 1.5,
                max_amount: 1.5,
                flow_state: true,
                flow_mode: FlowMode::Both
            },
            0
        ));
        let mut propulsion = Propulsion::with_capacity(2, 2);
        let config = EngineConfig {
            max_fuel_flow: 1.0,
            flow_multiplier: 1.0,
            mult_flow: 1.0,
            isp: [1.0; 3],
        };
        let propellant = [Propellant {
            resource_id: 1,
            mass_fraction: 1.0,
            density: 1.0,
            routing: RoutingMode::Local,
        }];
        let a = propulsion
            .insert(&store, root, config, &propellant)
            .unwrap();
        let b = propulsion
            .insert(&store, root, config, &propellant)
            .unwrap();
        let engines = [
            PoweredEngine {
                id: a,
                throttle: 1.0,
                direction: [1.0, 0.0, 0.0],
            },
            PoweredEngine {
                id: b,
                throttle: 1.0,
                direction: [0.0, 1.0, 0.0],
            },
        ];
        let mut body = Vessels::with_capacity(1);
        body.add(state()).unwrap();
        let mut mass = 3.5;
        let mut burns = [BurnResult::default(); 2];
        powered_tick_multiple(
            &FlightIntegrator::new(1.0, 0.0).unwrap(),
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            &engines,
            &mut burns,
            &mut mass,
            None,
            None,
        )
        .unwrap();
        near(burns[0].thrust, 1.0, 1e-12);
        near(burns[1].thrust, 0.5, 1e-12);
        near(mass, 2.0, 1e-12);
        // Δv applied directly; integrator then advances position by v*dt.
        let dv_x = (3.5_f64 / 2.5).ln();
        let dv_y = (2.5_f64 / 2.0).ln();
        near(body.state(0).velocity[0], dv_x, 1e-12);
        near(body.state(0).velocity[1], dv_y, 1e-12);
        near(body.state(0).position[0], 1.0 + dv_x, 1e-12);
        near(body.state(0).position[1], dv_y, 1e-12);
        let before = body.state(0);
        let mut outputs = [BurnResult::default(); 2];
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            powered_tick_multiple(
                &FlightIntegrator::new(1.0, 0.0).unwrap(),
                &mut body,
                vessel,
                &store,
                &mut resources,
                &propulsion,
                &[engines[0], engines[0]],
                &mut outputs,
                &mut mass,
                None,
                None,
            )
        }));
        assert_eq!(
            result.unwrap(),
            Err(PoweredTickError::DuplicateEngine { index: 1 })
        );
        near(mass, 2.0, 1e-12);
        assert_eq!(body.state(0).position, before.position);
        assert_eq!(outputs, [BurnResult::default(); 2]);
    }

    #[test]
    fn gravity_circular_orbit() {
        let mut v = Vessels::with_capacity(1);
        let mut s = state();
        s.velocity = [0.0, 1.0, 0.0];
        v.add(s).unwrap();
        let sim = FlightIntegrator::new(std::f64::consts::TAU / 4096.0, 1.0).unwrap();
        for _ in 0..4096 {
            sim.tick(&mut v, &[input()]).unwrap();
        }
        let s = v.state(0);
        near(s.position[0], 1.0, 1e-5);
        near(s.position[1], 0.0, 1e-5);
    }
    #[test]
    fn constant_force_and_mass_are_per_vessel() {
        let mut v = Vessels::with_capacity(2);
        v.add(state()).unwrap();
        v.add(state()).unwrap();
        let sim = FlightIntegrator::new(0.1, 0.0).unwrap();
        let inputs = [
            TickInput {
                force: [4.0, 0.0, 0.0],
                mass: 2.0,
                ..input()
            },
            input(),
        ];
        for _ in 0..10 {
            sim.tick(&mut v, &inputs).unwrap();
        }
        near(v.state(0).position[0], 2.0, 1e-12);
        near(v.state(0).velocity[0], 2.0, 1e-12);
        near(v.state(1).position[0], 1.0, 1e-12);
    }
    #[test]
    fn quaternion_and_torque_rotate_about_body_axis() {
        let mut v = Vessels::with_capacity(1);
        let mut s = state();
        s.inertia = [1.0, 1.0, 2.0];
        v.add(s).unwrap();
        let sim = FlightIntegrator::new(0.01, 0.0).unwrap();
        let t = TickInput {
            torque: [0.0, 0.0, 2.0],
            ..input()
        };
        for _ in 0..100 {
            sim.tick(&mut v, &[t]).unwrap();
        }
        let s = v.state(0);
        near(s.angular_velocity[2], 1.0, 1e-12);
        near(s.orientation[0], 0.25_f64.cos(), 1e-12);
        near(s.orientation[3], 0.25_f64.sin(), 1e-12);
        near(s.orientation.iter().map(|x| x * x).sum(), 1.0, 1e-12);
    }
    #[test]
    fn constructor_returns_typed_errors_for_invalid_configuration() {
        assert_eq!(
            FlightIntegrator::new(0.0, 1.0).unwrap_err(),
            FlightError::InvalidTimestep
        );
        assert_eq!(
            FlightIntegrator::new(f64::NAN, 1.0).unwrap_err(),
            FlightError::InvalidTimestep
        );
        assert_eq!(
            FlightIntegrator::new(1.0, -1.0).unwrap_err(),
            FlightError::InvalidGravityParameter
        );
        assert_eq!(
            FlightIntegrator::new(1.0, f64::INFINITY).unwrap_err(),
            FlightError::InvalidGravityParameter
        );
    }

    #[test]
    fn tick_rejects_bad_input_before_mutating_any_vessel() {
        let mut vessels = Vessels::with_capacity(2);
        vessels.add(state()).unwrap();
        let second = VesselState {
            position: [2.0, 0.0, 0.0],
            ..state()
        };
        vessels.add(second).unwrap();
        let before = [vessels.state(0), vessels.state(1)];
        let sim = FlightIntegrator::new(0.1, 0.0).unwrap();
        let bad = [
            input(),
            TickInput {
                mass: -1.0,
                ..input()
            },
        ];
        assert_eq!(
            sim.tick(&mut vessels, &bad),
            Err(FlightError::InvalidTickInput { index: 1 })
        );
        assert_eq!(vessels.state(0).position, before[0].position);
        assert_eq!(vessels.state(0).velocity, before[0].velocity);
        assert_eq!(vessels.state(1).position, before[1].position);
        assert_eq!(vessels.state(1).velocity, before[1].velocity);
        assert_eq!(
            sim.tick(&mut vessels, &[input()]),
            Err(FlightError::InputCountMismatch {
                vessels: 2,
                inputs: 1,
            })
        );
    }

    #[test]
    fn gravity_singularity_returns_error_without_mutation() {
        let mut vessels = Vessels::with_capacity(1);
        let mut origin = state();
        origin.position = [0.0; 3];
        vessels.add(origin).unwrap();
        let before = vessels.state(0);
        let sim = FlightIntegrator::new(0.1, 1.0).unwrap();
        assert_eq!(
            sim.tick(&mut vessels, &[input()]),
            Err(FlightError::SingularGravityPosition { index: 0 })
        );
        assert_eq!(vessels.state(0).position, before.position);
        assert_eq!(vessels.state(0).velocity, before.velocity);
    }

    #[test]
    fn rejects_nonpositive_inertia() {
        let mut v = Vessels::with_capacity(1);
        let mut s = state();
        s.inertia[0] = 0.0;
        assert!(v.add(s).is_err());
    }

    #[test]
    fn rejects_zero_capacity_before_state_validation() {
        let mut v = Vessels::with_capacity(0);
        assert_eq!(
            v.add(state()).unwrap_err(),
            crate::vessel::VesselError::VesselCapacityExceeded
        );
    }

    #[test]
    fn rejects_nan_and_inf() {
        let mut v = Vessels::with_capacity(1);
        let mut s = state();
        s.position = [f64::NAN, 0.0, 0.0];
        assert!(v.add(s).is_err());
        s.position = [10.0, 0.0, 0.0];
        s.velocity = [f64::INFINITY, 0.0, 0.0];
        assert!(v.add(s).is_err());
    }

    #[test]
    fn rejects_non_finite_or_zero_quaternion() {
        let mut v = Vessels::with_capacity(1);
        let mut s = state();
        s.orientation = [0.0; 4];
        assert!(v.add(s).is_err());
        s.orientation = [f64::NAN, 0.0, 0.0, 0.0];
        assert!(v.add(s).is_err());
    }

    #[test]
    fn accepts_valid_state_and_returns_index() {
        let mut v = Vessels::with_capacity(2);
        assert_eq!(v.add(state()).unwrap(), 0);
        assert_eq!(v.add(state()).unwrap(), 1);
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn invalid_state_and_capacity_errors_preserve_existing_state() {
        let mut v = Vessels::with_capacity(2);
        let original = state();
        assert_eq!(v.add(original).unwrap(), 0);
        let before = v.state(0);

        let mut invalid = state();
        invalid.position[1] = f64::NAN;
        assert!(matches!(
            v.add(invalid),
            Err(crate::vessel::VesselError::InvalidState(_))
        ));
        assert_eq!(v.state(0).position, before.position);
        assert_eq!(v.state(0).velocity, before.velocity);
        assert_eq!(v.state(0).orientation, before.orientation);
        assert_eq!(v.state(0).angular_velocity, before.angular_velocity);
        assert_eq!(v.state(0).inertia, before.inertia);

        assert_eq!(v.add(state()).unwrap(), 1);
        assert_eq!(
            v.add(state()).unwrap_err(),
            crate::vessel::VesselError::VesselCapacityExceeded
        );
        assert_eq!(v.len(), 2);
        assert_eq!(v.state(0).position, before.position);
        assert_eq!(v.state(0).velocity, before.velocity);
        assert_eq!(v.state(0).orientation, before.orientation);
        assert_eq!(v.state(0).angular_velocity, before.angular_velocity);
        assert_eq!(v.state(0).inertia, before.inertia);
    }
}
