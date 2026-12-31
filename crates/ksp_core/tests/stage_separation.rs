use ksp_core::flight::VesselState;
use ksp_core::modules::Decouplers;
use ksp_core::part::{Attachment, AttachmentKind};
use ksp_core::resource::{FlowMode, PartResource};
use ksp_core::resources::{RoutedResources, RoutingMode};
use ksp_core::session::Session;
use ksp_core::vessel::VesselStore;

fn default_vessel_state() -> VesselState {
    VesselState {
        position: [1.0, 0.0, 0.0],
        velocity: [0.0, 1.0, 0.0],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0, 0.0, 0.0],
        inertia: [1.0, 1.0, 1.0],
    }
}

#[test]
fn bounded_stage_separation_acceptance_test() {
    const FUEL: i32 = 1;

    // 1. Initialize vessel store and part hierarchy (parent upper stage, child lower stage)
    let mut store = VesselStore::with_capacity(4, 2);
    let (parent_vessel, upper) = store.insert_root(true).unwrap();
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

    // 2. Initialize session and register parent vessel
    let mut session = Session::new(0.1, 10, 2).unwrap();
    let session_upper_id = session.register_vessel(default_vessel_state()).unwrap();
    assert_eq!(session.vessels().len(), 1);
    assert_eq!(session.active_vessel(), Some(session_upper_id));

    // 3. Setup resources across both parts before separation
    let mut resources = RoutedResources::with_capacity(4, 4, 0);
    assert!(resources.insert(
        &store,
        upper,
        FUEL,
        PartResource {
            amount: 5.0,
            max_amount: 10.0,
            flow_state: true,
            flow_mode: FlowMode::Both,
        },
        0
    ));
    assert!(resources.insert(
        &store,
        lower,
        FUEL,
        PartResource {
            amount: 5.0,
            max_amount: 10.0,
            flow_state: true,
            flow_mode: FlowMode::Both,
        },
        0
    ));

    // Before separation, RoutingMode::Vessel can pull across upper and lower since they share parent_vessel
    assert_eq!(
        resources.request(&store, upper, FUEL, 2.0, RoutingMode::Vessel),
        2.0
    );

    // 4. Setup decoupler and activate stage 1
    let mut decouplers = Decouplers::with_capacity(1);
    decouplers.insert(upper, lower, 1, true).unwrap();

    let split_count = decouplers
        .activate_stage(&mut store, parent_vessel, 1)
        .unwrap();
    assert_eq!(split_count, 1);
    assert_eq!(decouplers.decoupled(), &[true]);

    // 5. Assert physical split semantics
    assert_eq!(store.owner(upper), Ok(parent_vessel));
    assert_eq!(store.root(parent_vessel), Ok(upper));

    let child_vessel = store.owner(lower).unwrap();
    assert_ne!(child_vessel, parent_vessel);
    assert_eq!(store.root(child_vessel), Ok(lower));
    assert_eq!(store.roots(), &[upper, lower]);

    // 6. Register child vessel in session, demonstrating session-level multi-vessel continuity
    let session_child_id = session.register_vessel(default_vessel_state()).unwrap();
    assert_eq!(session.vessels().len(), 2);

    // 7. Assert resource partition semantics after stage separation
    // With Vessel routing from upper, only upper's parts are visited (lower is now separate vessel)
    // Upper had 5.0 before split, drained 1.0 proportionally before split → 4.0 remaining
    let available_upper = resources.available(&store, upper, FUEL, RoutingMode::Vessel);
    assert!(
        (available_upper - 4.0).abs() < 1e-10,
        "available_upper={available_upper}"
    );

    let available_lower = resources.available(&store, lower, FUEL, RoutingMode::Vessel);
    // Lower untouched directly but drained proportionally before split → 4.0 remaining
    assert!(
        (available_lower - 4.0).abs() < 1e-10,
        "available_lower={available_lower}"
    );

    // Requesting from upper should only fulfill from upper's tanks (4.0 available)
    let fulfilled = resources.request(&store, upper, FUEL, 3.0, RoutingMode::Vessel);
    assert_eq!(fulfilled, 3.0);
    assert_eq!(resources.get(upper, FUEL).unwrap().amount, 1.0);
    assert_eq!(resources.get(lower, FUEL).unwrap().amount, 4.0); // lower untouched after split

    // 8. Assert identity semantics
    // New vessel IDs after split
    assert_eq!(store.owner(upper), Ok(parent_vessel));
    assert_eq!(store.owner(lower), Ok(child_vessel));
    assert_ne!(parent_vessel, child_vessel);

    // Session vessel IDs are distinct
    assert_ne!(session_upper_id, session_child_id);
}
