//! Idealized airless surface launch with scripted fixed-world thrust directions.
//! There is no ground collision, atmosphere, steering dynamics, separation impulse,
//! or propagation of the discarded stage. This is not a realistic guidance model.

use ksp_core::flight::{FlightIntegrator, PoweredEngine, VesselState, Vessels, powered_tick};
use ksp_core::modules::Decouplers;
use ksp_core::orbit::elements_from_state_vectors;
use ksp_core::part::{Attachment, AttachmentKind};
use ksp_core::propulsion::{EngineConfig, Propellant, Propulsion};
use ksp_core::resource::{FlowMode, PartResource};
use ksp_core::resources::{RoutedResources, RoutingMode};
use ksp_core::vessel::VesselStore;

fn run_launch(dt: f64, steps_per_second: usize) -> (VesselState, f64, f64) {
    const MU: f64 = 1.0;
    const BODY_RADIUS: f64 = 1.0;
    const FUEL: i32 = 1;
    let mut store = VesselStore::with_capacity(2, 2);
    let (vessel, upper) = store.insert_root(true).unwrap();
    let lower = store
        .insert_child(
            upper,
            Attachment {
                kind: AttachmentKind::Surface,
                crossfeed: true,
            },
            true,
        )
        .unwrap();
    let mut resources = RoutedResources::with_capacity(2, 2, 0);
    for (part, amount) in [(lower, 0.7), (upper, 0.5)] {
        assert!(resources.insert(
            &store,
            part,
            FUEL,
            PartResource {
                amount,
                max_amount: amount,
                flow_state: true,
                flow_mode: FlowMode::Both,
            },
            0
        ));
    }
    let mut propulsion = Propulsion::with_capacity(2, 2);
    let config = EngineConfig {
        max_fuel_flow: 1.0,
        flow_multiplier: 1.0,
        mult_flow: 1.0,
        isp: [5.84, 1.0, 1.0],
    };
    let mixture = [Propellant {
        resource_id: FUEL,
        mass_fraction: 1.0,
        density: 1.0,
        routing: RoutingMode::Local,
    }];
    let first = propulsion.insert(&store, lower, config, &mixture).unwrap();
    let second = propulsion.insert(&store, upper, config, &mixture).unwrap();
    let mut decouplers = Decouplers::with_capacity(1);
    decouplers.insert(upper, lower, 1, true).unwrap();
    let mut body = Vessels::with_capacity(1);
    body.add(VesselState {
        position: [BODY_RADIUS, 0.0, 0.0],
        velocity: [0.0; 3],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        inertia: [1.0; 3],
    })
    .unwrap();
    let integrator = FlightIntegrator::new(dt, MU).unwrap();
    // Dry masses: upper 2, lower 1. Fuel density is one.
    let mut mass = 4.2;
    let mut consumed_first = 0.0;
    // Independently tuned with a numerical point-mass simulation: lift vertically,
    // then pitch toward the tangent using a fixed world-frame direction.
    for _ in 0..(7 * steps_per_second / 10) {
        let burn = powered_tick(
            &integrator,
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            PoweredEngine {
                id: first,
                throttle: 1.0,
                direction: [1.0, 0.0, 0.0],
            },
            &mut mass,
            None,
        )
        .unwrap();
        assert!(burn.thrust > 0.0);
        consumed_first += burn.consumed_mass;
        assert!(
            body.state(0)
                .position
                .iter()
                .map(|x| x * x)
                .sum::<f64>()
                .sqrt()
                > BODY_RADIUS
        );
    }
    assert!((consumed_first - 0.7).abs() < 1e-10);
    assert!(resources.get(lower, FUEL).unwrap().amount.abs() < 1e-10);
    assert_eq!(resources.get(upper, FUEL).unwrap().amount, 0.5);
    assert!((mass - 3.5).abs() < 1e-10);
    assert_eq!(decouplers.activate_stage(&mut store, vessel, 1), Ok(1));
    assert_eq!(decouplers.decoupled(), &[true]);
    assert_eq!(store.owner(upper), Ok(vessel));
    let discarded = store.owner(lower).unwrap();
    assert_ne!(discarded, vessel);
    assert_eq!(store.root(discarded), Ok(lower));
    // Drop the depleted lower stage's dry mass; no impulse is applied.
    mass -= 1.0;
    let mut consumed_second = 0.0;
    for _ in 0..(steps_per_second / 2) {
        let burn = powered_tick(
            &integrator,
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            PoweredEngine {
                id: second,
                throttle: 1.0,
                direction: [1.745_f64.cos(), 1.745_f64.sin(), 0.0],
            },
            &mut mass,
            None,
        )
        .unwrap();
        assert!(burn.thrust > 0.0);
        consumed_second += burn.consumed_mass;
        assert!(
            body.state(0)
                .position
                .iter()
                .map(|x| x * x)
                .sum::<f64>()
                .sqrt()
                > BODY_RADIUS
        );
    }
    assert!((consumed_second - 0.5).abs() < 1e-10);
    assert!(resources.get(upper, FUEL).unwrap().amount.abs() < 1e-10);
    assert!((mass - 2.0).abs() < 1e-10);
    assert!(
        resources
            .request(&store, upper, FUEL, 0.1, RoutingMode::Vessel)
            .abs()
            < 1e-10
    );
    assert!(resources.get(lower, FUEL).unwrap().amount.abs() < 1e-10);
    let final_state = body.state(0);
    let orbit =
        elements_from_state_vectors(final_state.position, final_state.velocity, MU).unwrap();
    let periapsis = orbit.semi_latus_rectum / (1.0 + orbit.eccentricity);
    assert!(
        orbit.specific_energy < 0.0 && orbit.eccentricity < 1.0,
        "{orbit:?}"
    );
    assert!(
        periapsis > BODY_RADIUS,
        "periapsis={periapsis}, orbit={orbit:?}"
    );
    (final_state, orbit.specific_energy, periapsis)
}

#[test]
fn scripted_airless_two_stage_burn_reaches_bound_orbit() {
    let (coarse, coarse_energy, coarse_periapsis) = run_launch(0.01, 100);
    let (fine, fine_energy, fine_periapsis) = run_launch(0.005, 200);
    for (a, b) in coarse.position.iter().zip(fine.position) {
        assert!((a - b).abs() < 0.05, "{a} != {b}");
    }
    for (a, b) in coarse.velocity.iter().zip(fine.velocity) {
        assert!((a - b).abs() < 0.05, "{a} != {b}");
    }
    assert!((coarse_energy - fine_energy).abs() < 0.05);
    assert!((coarse_periapsis - fine_periapsis).abs() < 0.05);
}
