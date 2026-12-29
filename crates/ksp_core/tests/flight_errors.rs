use ksp_core::autopilot::{AttitudeHold, Nozzle};
use ksp_core::flight::{
    FlightIntegrator, PoweredEngine, PoweredTickError, RcsActuation, VesselState, Vessels,
    WheelHold, try_powered_tick_multiple,
};
use ksp_core::propulsion::{BurnResult, EngineConfig, Propellant, Propulsion};
use ksp_core::resource::{FlowMode, PartResource};
use ksp_core::resources::{RoutedResources, RoutingMode};
use ksp_core::vessel::{VesselId, VesselStore};

fn state() -> VesselState {
    VesselState {
        position: [10.0, 0.0, 0.0],
        velocity: [0.0; 3],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        inertia: [1.0; 3],
    }
}

fn fixture() -> (
    FlightIntegrator,
    Vessels,
    VesselStore,
    VesselId,
    ksp_core::part::PartId,
    ksp_core::part::PartId,
    RoutedResources,
    Propulsion,
    ksp_core::propulsion::EngineId,
    ksp_core::propulsion::EngineId,
) {
    let integrator = FlightIntegrator::new(0.1, 0.0).unwrap();
    let mut body = Vessels::with_capacity(2);
    body.add(state()).unwrap();
    let mut store = VesselStore::with_capacity(2, 2);
    let (vessel, root) = store.insert_root(true).unwrap();
    let (_, other_root) = store.insert_root(true).unwrap();
    let mut resources = RoutedResources::with_capacity(2, 1, 0);
    assert!(resources.insert(
        &store,
        root,
        1,
        PartResource {
            amount: 2.0,
            max_amount: 2.0,
            flow_state: true,
            flow_mode: FlowMode::Both,
        },
        0,
    ));
    let mut propulsion = Propulsion::with_capacity(2, 2);
    let config = EngineConfig {
        max_fuel_flow: 1.0,
        flow_multiplier: 1.0,
        mult_flow: 1.0,
        isp: [1.0; 3],
    };
    let mixture = [Propellant {
        resource_id: 1,
        mass_fraction: 1.0,
        density: 1.0,
        routing: RoutingMode::Local,
    }];
    let engine = propulsion.insert(&store, root, config, &mixture).unwrap();
    let other_engine = propulsion
        .insert(&store, other_root, config, &mixture)
        .unwrap();
    (
        integrator,
        body,
        store,
        vessel,
        root,
        other_root,
        resources,
        propulsion,
        engine,
        other_engine,
    )
}

fn engine(id: ksp_core::propulsion::EngineId, throttle: f64) -> PoweredEngine {
    PoweredEngine {
        id,
        throttle,
        direction: [1.0, 0.0, 0.0],
    }
}

struct TickSnapshot {
    body: VesselState,
    resource: PartResource,
    mass: f64,
    burns: [BurnResult; 2],
    commands: [f64; 1],
    controller: String,
}

struct TickView<'a> {
    body: &'a Vessels,
    resources: &'a RoutedResources,
    root: ksp_core::part::PartId,
    mass: f64,
    burns: &'a [BurnResult],
    commands: &'a [f64],
    controller: &'a AttitudeHold,
}

fn assert_unchanged(actual: TickView<'_>, snapshot: &TickSnapshot) {
    let TickView {
        body,
        resources,
        root,
        mass,
        burns,
        commands,
        controller,
    } = actual;
    let actual = body.state(0);
    assert_eq!(actual.position, snapshot.body.position);
    assert_eq!(actual.velocity, snapshot.body.velocity);
    assert_eq!(actual.orientation, snapshot.body.orientation);
    assert_eq!(actual.angular_velocity, snapshot.body.angular_velocity);
    assert_eq!(actual.inertia, snapshot.body.inertia);
    assert_eq!(resources.get(root, 1), Some(snapshot.resource));
    assert_eq!(mass, snapshot.mass);
    assert_eq!(burns, &snapshot.burns[..burns.len()]);
    assert_eq!(commands, &snapshot.commands[..commands.len()]);
    assert_eq!(format!("{controller:?}"), snapshot.controller);
}

#[test]
fn invalid_preflight_inputs_leave_all_tick_state_unchanged() {
    let nozzles = [Nozzle {
        position: [1.0, 0.0, 0.0],
        direction: [0.0, 1.0, 0.0],
        max_force: 2.0,
    }];
    let invalid_nozzle = [Nozzle {
        max_force: f64::NAN,
        ..nozzles[0]
    }];

    for case in 0..13 {
        let (
            integrator,
            mut body,
            store,
            vessel,
            root,
            other_root,
            mut resources,
            propulsion,
            id,
            other_id,
        ) = fixture();
        let resource = resources.get(root, 1).unwrap();
        let mut mass = if case == 1 { 0.0 } else { 5.0 };
        let burns = [
            BurnResult {
                thrust: 7.0,
                consumed_mass: 8.0,
            },
            BurnResult {
                thrust: 9.0,
                consumed_mass: 10.0,
            },
        ];
        let mut commands = [0.37];
        let mut controller = AttitudeHold::new([1.0; 3], [0.2; 3], [0.1; 3], [10.0; 3]);

        if case == 0 {
            body.add(state()).unwrap();
        }
        let expected_body = if case == 0 { state() } else { body.state(0) };
        let snapshot = TickSnapshot {
            body: expected_body,
            resource,
            mass,
            burns,
            commands,
            controller: format!("{controller:?}"),
        };
        let (engines, hold_target, rcs_requester, density, nozzle_set, command_slice) = match case {
            2 => (
                &[engine(ksp_core::propulsion::EngineId(99), 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            3 => (
                &[engine(other_id, 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            4 => (
                &[engine(id, 1.0)][..],
                [0.0; 4],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            5 => (
                &[engine(id, 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                other_root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            6 => (
                &[engine(id, 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                f64::NAN,
                &nozzles[..],
                &mut commands[..],
            ),
            7 => (
                &[engine(id, 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &invalid_nozzle[..],
                &mut commands[..],
            ),
            8 => (
                &[engine(id, f64::NAN)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            9 => (
                &[engine(id, 1.0), engine(id, 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            10 => (
                &[PoweredEngine {
                    direction: [2.0, 0.0, 0.0],
                    ..engine(id, 1.0)
                }][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            11 => (
                &[engine(id, 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..],
            ),
            _ => (
                &[engine(id, 1.0)][..],
                [0.0, 0.0, 0.0, 1.0],
                root,
                1.0,
                &nozzles[..],
                &mut commands[..0],
            ),
        };
        let mut output = burns;
        let result = try_powered_tick_multiple(
            &integrator,
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            engines,
            if case == 9 {
                &mut output
            } else if case == 11 {
                &mut output[..0]
            } else {
                &mut output[..1]
            },
            &mut mass,
            Some(WheelHold {
                controller: &mut controller,
                target: hold_target,
                limits: [1.0; 3],
            }),
            Some(RcsActuation {
                requester: rcs_requester,
                resource_id: 1,
                routing: RoutingMode::Local,
                density,
                mass_per_impulse: 1.0,
                nozzles: nozzle_set,
                commands: command_slice,
            }),
        );
        let expected = match case {
            0 => PoweredTickError::BodyShape { vessels: 2 },
            1 => PoweredTickError::InvalidMass,
            2 => PoweredTickError::InvalidEngine { index: 0 },
            3 => PoweredTickError::EngineOwnership { index: 0 },
            4 => PoweredTickError::InvalidHoldTarget,
            5 => PoweredTickError::InvalidRcsRequester,
            6 => PoweredTickError::InvalidRcsParameters,
            7 => PoweredTickError::InvalidNozzle { index: 0 },
            8 => PoweredTickError::InvalidThrottle { index: 0 },
            9 => PoweredTickError::DuplicateEngine { index: 1 },
            10 => PoweredTickError::InvalidDirection { index: 0 },
            11 => PoweredTickError::OutputShape {
                engines: 1,
                burns: 0,
            },
            _ => PoweredTickError::RcsShape {
                nozzles: 1,
                commands: 0,
            },
        };
        assert_eq!(result, Err(expected), "case {case}");
        assert_unchanged(
            TickView {
                body: &body,
                resources: &resources,
                root,
                mass,
                burns: &output,
                commands: &commands,
                controller: &controller,
            },
            &snapshot,
        );
    }
}
