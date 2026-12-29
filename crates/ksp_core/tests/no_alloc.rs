use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ksp_core::autopilot::{AttitudeHold, Nozzle};
use ksp_core::flight::{
    FlightIntegrator, PoweredEngine, RcsActuation, TickInput, VesselState, Vessels, WheelHold,
    powered_tick, powered_tick_multiple,
};
use ksp_core::modules::Decouplers;
use ksp_core::part::{Attachment, AttachmentKind};
use ksp_core::propulsion::{BurnResult, EngineConfig, Propellant, Propulsion};
use ksp_core::resource::{FlowMode, PartResource};
use ksp_core::resources::{RoutedResources, RoutingMode};
use ksp_core::vessel::VesselStore;

struct CountingAllocator;

thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_allocation() {
    let _ = COUNT.try_with(|count| {
        if let Some(n) = count.get() {
            count.set(Some(n.saturating_add(1)));
        }
    });
}

// SAFETY: All operations delegate unchanged to the system allocator; the
// thread-local counter does not allocate or access the allocated memory.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        // SAFETY: The caller guarantees a valid allocation layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        // SAFETY: The caller guarantees a valid allocation layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation();
        // SAFETY: The caller guarantees the pointer, layout and size are valid.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The caller guarantees the pointer and layout match an allocation.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

struct Scope;
impl Drop for Scope {
    fn drop(&mut self) {
        COUNT.with(|count| count.set(None));
    }
}

fn measured<T>(f: impl FnOnce() -> T) -> (T, usize) {
    COUNT.with(|count| {
        assert!(count.get().is_none(), "nested allocation measurement");
        count.set(Some(0));
    });
    let guard = Scope;
    let result = f();
    let count = COUNT.with(|count| count.get().unwrap());
    drop(guard);
    (result, count)
}

#[test]
fn preallocated_operations_do_not_allocate() {
    let mut bodies = Vessels::with_capacity(1);
    bodies
        .add(VesselState {
            position: [10.0, 0.0, 0.0],
            velocity: [0.0, 1.0, 0.0],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0, 0.0, 0.1],
            inertia: [1.0; 3],
        })
        .unwrap();
    let integrator = FlightIntegrator::new(0.01, 1.0).unwrap();
    let inputs = [TickInput {
        force: [1.0, 0.0, 0.0],
        torque: [0.0, 0.0, 0.1],
        mass: 2.0,
    }];

    let mut vessels = VesselStore::with_capacity(2, 2);
    let (vessel, root) = vessels.insert_root(true).unwrap();
    let child = vessels
        .insert_child(
            root,
            Attachment {
                kind: AttachmentKind::Surface,
                crossfeed: true,
            },
            true,
        )
        .unwrap();
    let mut resources = RoutedResources::with_capacity(2, 1, 0);
    assert!(resources.insert(
        &vessels,
        child,
        1,
        PartResource {
            amount: 10.0,
            max_amount: 10.0,
            flow_state: true,
            flow_mode: FlowMode::Both
        },
        0
    ));
    let mut decouplers = Decouplers::with_capacity(1);
    decouplers.insert(root, child, 0, true).unwrap();

    let ((fulfilled, splits), allocations) = measured(|| {
        integrator.tick(&mut bodies, &inputs).unwrap();
        let fulfilled = resources.request(&vessels, root, 1, 2.0, RoutingMode::Stack);
        let splits = decouplers.activate_stage(&mut vessels, vessel, 0);
        (fulfilled, splits)
    });
    assert_eq!(allocations, 0);
    assert_eq!(fulfilled, 2.0);
    assert_eq!(resources.get(child, 1).unwrap().amount, 8.0);
    assert_eq!(splits, Ok(1));
    assert_ne!(vessels.owner(child).unwrap(), vessel);
    assert_ne!(bodies.state(0).position, [10.0, 0.0, 0.0]);
}

#[test]
fn multi_engine_tick_with_wheel_and_rcs_does_not_allocate() {
    let mut store = VesselStore::with_capacity(1, 1);
    let (vessel, root) = store.insert_root(true).unwrap();
    let mut resources = RoutedResources::with_capacity(1, 2, 0);
    for (id, amount) in [(1, 1.5), (2, 1.0)] {
        assert!(resources.insert(
            &store,
            root,
            id,
            PartResource {
                amount,
                max_amount: amount,
                flow_state: true,
                flow_mode: FlowMode::Both,
            },
            0,
        ));
    }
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
    let mut burns = [BurnResult::default(); 2];
    let nozzles = [Nozzle {
        position: [1.0, 0.0, 0.0],
        direction: [0.0, 1.0, 0.0],
        max_force: 2.0,
    }];
    let mut commands = [0.0];
    let mut controller = AttitudeHold::new([1.0; 3], [0.0; 3], [0.0; 3], [10.0; 3]);
    let mut body = Vessels::with_capacity(1);
    body.add(VesselState {
        position: [10.0, 0.0, 0.0],
        velocity: [0.0; 3],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        inertia: [1.0; 3],
    })
    .unwrap();
    let integrator = FlightIntegrator::new(1.0, 0.0).unwrap();
    let mut mass = 5.0;

    let (wrench, allocations) = measured(|| {
        powered_tick_multiple(
            &integrator,
            &mut body,
            vessel,
            &store,
            &mut resources,
            &propulsion,
            &engines,
            &mut burns,
            &mut mass,
            Some(WheelHold {
                controller: &mut controller,
                target: [0.0, 0.0, 0.0, 1.0],
                limits: [0.2; 3],
            }),
            Some(RcsActuation {
                requester: root,
                resource_id: 2,
                routing: RoutingMode::Local,
                density: 1.0,
                mass_per_impulse: 1.0,
                nozzles: &nozzles,
                commands: &mut commands,
            }),
        )
        .unwrap()
    });
    assert_eq!(allocations, 0);
    assert_eq!(burns[0].consumed_mass, 1.0);
    assert_eq!(burns[1].consumed_mass, 0.5);
    assert_eq!(burns[0].thrust, 1.0);
    assert_eq!(burns[1].thrust, 0.5);
    assert_eq!(resources.get(root, 1).unwrap().amount, 0.0);
    assert!(commands[0] > 0.0);
    assert!(wrench.torque[2] > 0.0);
    assert!(resources.get(root, 2).unwrap().amount < 1.0);
    assert!((mass - (5.0 - 1.5 - wrench.force[1])).abs() < 1e-12);
    let state = body.state(0);
    assert!(state.velocity[0] > 0.0 && state.velocity[1] > 0.0);
    assert!((state.angular_velocity[2] - wrench.torque[2] - 0.2).abs() < 1e-12);
}

#[test]
fn powered_and_depleted_ticks_do_not_allocate() {
    let mut store = VesselStore::with_capacity(2, 2);
    let (vessel, root) = store.insert_root(true).unwrap();
    let child = store
        .insert_child(
            root,
            Attachment {
                kind: AttachmentKind::Surface,
                crossfeed: true,
            },
            true,
        )
        .unwrap();
    let mut resources = RoutedResources::with_capacity(2, 1, 0);
    assert!(resources.insert(
        &store,
        root,
        1,
        PartResource {
            amount: 1.0,
            max_amount: 1.0,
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
    let engine = PoweredEngine {
        id,
        throttle: 1.0,
        direction: [0.0, 1.0, 0.0],
    };
    let mut body = Vessels::with_capacity(1);
    body.add(VesselState {
        position: [10.0, 0.0, 0.0],
        velocity: [0.0; 3],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        inertia: [1.0; 3],
    })
    .unwrap();
    let integrator = FlightIntegrator::new(1.0, 1.0).unwrap();
    let mut mass = 3.0;
    let mut decouplers = Decouplers::with_capacity(1);
    decouplers.insert(root, child, 0, true).unwrap();

    let (burn, allocations) = measured(|| {
        powered_tick(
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
        .unwrap()
    });
    assert_eq!(allocations, 0);
    assert_eq!(burn.thrust, 1.0);
    assert_eq!(burn.consumed_mass, 1.0);
    assert_eq!(mass, 2.0);
    assert_eq!(resources.get(root, 1).unwrap().amount, 0.0);
    assert!(body.state(0).velocity[1] > 0.0);

    let (split, allocations) = measured(|| decouplers.activate_stage(&mut store, vessel, 0));
    assert_eq!(allocations, 0);
    assert_eq!(split, Ok(1));
    assert_ne!(store.owner(child).unwrap(), vessel);

    let before = body.state(0);
    let (burn, allocations) = measured(|| {
        powered_tick(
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
        .unwrap()
    });
    assert_eq!(allocations, 0);
    assert_eq!(burn.thrust, 0.0);
    assert_eq!(burn.consumed_mass, 0.0);
    assert_eq!(mass, 2.0);
    assert_eq!(resources.get(root, 1).unwrap().amount, 0.0);
    assert_ne!(body.state(0).position, before.position);
}
