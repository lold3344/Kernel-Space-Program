use super::*;
use ksp_assets::part_catalogue::PartCatalogue;

/// Synthetic catalogue used by every assembly fixture. Mirrors the shapes the
/// installed probes observe: a command pod, a stack tank, an SRB and a
/// surface-science part. Masses are in the density file's units.
const SYNTHETIC_CATALOGUE: &str = "
PART {
    name = pod
    mass = 0.8
    node_stack_bottom = 0, -0.4, 0, 0, -1, 0, 1
    node_stack_top = 0, 0.6, 0, 0, 1, 0, 0
    node_attach = 0, 0, 0, 0, 1, 0
    RESOURCE {
        name = ElectricCharge
        amount = 50
        maxAmount = 50
    }
    MODULE {
        name = ModuleReactionWheel
    }
}
PART {
    name = srb
    mass = 0.5
    node_stack_top = 0, 0.75, 0, 0, 1, 0, 1
    node_stack_bottom = 0, -1, 0, 0, -1, 0, 1
    MODULE {
        name = ModuleEngines
        maxThrust = 192
        throttleLocked = True
        PROPELLANT {
            name = SolidFuel
            ratio = 1.0
        }
        atmosphereCurve {
            key = 0 165
            key = 1 140
            key = 6 0.001
        }
    }
    RESOURCE {
        name = SolidFuel
        amount = 140
        maxAmount = 140
    }
}
PART {
    name = goo
    mass = 0.01
    node_attach = 0, 0, 0, 0, 1, 0
    RESOURCE {
        name = SolidFuel
        amount = 1
        maxAmount = 1
    }
    RESOURCE {
        name = LiquidFuel
        amount = 1
        maxAmount = 1
    }
    MODULE {
        name = ModuleScienceExperiment
    }
}
PART {
    name = booster
    mass = 1.5
    node_stack_top = 0, 0.7, 0, 0, 1, 0, 1
    node_stack_bottom = 0, -1, 0, 0, -1, 0, 1
    MODULE {
        name = ModuleEngines
        maxThrust = 215
        PROPELLANT {
            name = LiquidFuel
            ratio = 0.9
        }
        PROPELLANT {
            name = Oxidizer
            ratio = 1.1
        }
        atmosphereCurve {
            key = 0 320
            key = 1 250
            key = 6 0.001
        }
    }
    RESOURCE {
        name = LiquidFuel
        amount = 90
        maxAmount = 90
    }
    RESOURCE {
        name = Oxidizer
        amount = 110
        maxAmount = 110
    }
}";

const SYNTHETIC_DENSITIES: &str = "
RESOURCE_DEFINITION {
    name = SolidFuel
    density = 0.0075
}
RESOURCE_DEFINITION {
    name = LiquidFuel
    density = 0.005
    flowMode = STACK_PRIORITY_SEARCH
}
RESOURCE_DEFINITION {
    name = Oxidizer
    density = 0.005
    flowMode = STACK_PRIORITY_SEARCH
}
RESOURCE_DEFINITION {
    name = ElectricCharge
    density = 0
}";

fn fixture() -> (PartCatalogue, ResourceDensities) {
    (
        PartCatalogue::synthetic(SYNTHETIC_CATALOGUE).unwrap(),
        ResourceDensities::parse(SYNTHETIC_DENSITIES).unwrap(),
    )
}

fn craft_text(parts: &str) -> String {
    format!("ship = test\nversion = test\ntype = VAB\n{parts}")
}

fn srb_craft() -> String {
    craft_text(
        "PART {
        part = srb_1
        persistentId = 1
        pos = 0, 2, 0
        rot = 0, 0, 0, 1
        istg = 0
        dstg = 0
        modMass = 0
        attm = 0
        MODULE {
            name = ModuleEngines
            isEnabled = True
            EngineIgnited = True
            stagingEnabled = True
            thrustPercentage = 100
        }
        RESOURCE {
            name = SolidFuel
            amount = 140
            maxAmount = 140
            flowState = True
        }
    }",
    )
}

fn srb_stack_pod_craft() -> String {
    craft_text(
        "PART {
        part = pod_10
        persistentId = 10
        pos = 0, 3.4, 0
        rot = 0, 0, 0, 1
        istg = -1
        dstg = 0
        modMass = 0
        attm = 0
        link = srb_1
        attN = bottom,srb_1_1|1|0
        RESOURCE {
            name = ElectricCharge
            amount = 50
            maxAmount = 50
            flowState = True
        }
    }
    PART {
        part = srb_1
        persistentId = 1
        pos = 0, 2.4, 0
        rot = 0, 0, 0, 1
        istg = 0
        dstg = 0
        modMass = 0
        attm = 0
        attN = top,pod_10_1|-1|0
        MODULE {
            name = ModuleEngines
            isEnabled = True
            stagingEnabled = True
            thrustPercentage = 100
        }
        RESOURCE {
            name = SolidFuel
            amount = 140
            maxAmount = 140
            flowState = True
        }
    }",
    )
}

#[test]
fn single_part_srb_assembles_with_ksp_engine_flow() {
    let (catalogue, densities) = fixture();
    let craft = Craft::parse(&srb_craft(), &catalogue).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();

    assert_eq!(assembled.vessel.len(), 1);
    assert_eq!(assembled.propulsion.len(), 1);
    assert_eq!(assembled.engines.len(), 1);
    let engine = &assembled.engines[0];
    assert_eq!(engine.part, 0);
    assert!(engine.throttle_locked);
    assert!(engine.enabled);
    assert!(engine.ignited);
    assert_eq!(engine.thrust_percentage, 100.0);
    assert_eq!(
        engine.atmosphere_isp,
        vec![(0.0, 165.0), (1.0, 140.0), (6.0, 0.001)]
    );
    // maxFuelFlow = 192 / (165 * 9.80665), KSP g constant.
    let expected_flow = 192.0 / (165.0 * 9.80665);
    let config = assembled.propulsion.config_of(engine.id).unwrap();
    assert!((config.max_fuel_flow - expected_flow).abs() < 1e-12);
    assert!((config.isp[0] - 165.0).abs() < 1e-12);
    // Saved tank: 140 units of SolidFuel at 0.0075 per unit.
    assert!((assembled.resource_mass - 140.0 * 0.0075).abs() < 1e-12);
    assert!((assembled.dry_mass - 0.5).abs() < 1e-12);
    assert!((assembled.total_mass() - (0.5 + 1.05)).abs() < 1e-12);
}

#[test]
fn saved_crossfeed_toggle_overrides_part_definition() {
    let (catalogue, densities) = fixture();
    let text = srb_craft().replace(
        "attm = 0",
        "attm = 0\nMODULE {\nname = ModuleToggleCrossfeed\ncrossfeedStatus = False\n}",
    );
    let craft = Craft::parse(&text, &catalogue).unwrap();
    assert!(craft.parts()[0].definition.fuel_cross_feed);
    assert_eq!(craft.parts()[0].fuel_cross_feed, Some(false));
    let assembled = assemble(&craft, &densities).unwrap();
    assert_eq!(assembled.vessel.forest().crossfeed(), [false]);
}

#[test]
fn stack_attachment_preserves_node_ids_and_mass_matches_craft_sum() {
    let (catalogue, densities) = fixture();
    let craft = Craft::parse(&srb_stack_pod_craft(), &catalogue).unwrap();
    let reference = craft.mass(&densities).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();

    // Root-first order: pod (file index 0) then srb (file index 1).
    assert_eq!(assembled.vessel.len(), 2);
    let forest = assembled.vessel.forest();
    assert!(forest.parents()[0].is_none());
    assert_eq!(
        forest.parents()[1],
        Some(PartId(0)),
        "srb must attach to the pod"
    );
    assert!(matches!(
        forest.attachments()[1],
        Some(CoreAttachment {
            kind: AttachmentKind::Stack {
                parent_node: 0,
                child_node: 0,
            },
            crossfeed: true,
        })
    ));
    assert!((assembled.dry_mass - reference.dry_tonnes).abs() < 1e-12);
    assert!((assembled.resource_mass - reference.resource_tonnes).abs() < 1e-12);
    assert!((assembled.total_mass() - reference.total_tonnes).abs() < 1e-12);
}

#[test]
fn surface_local_tanks_are_local_and_networked_propellant_is_rejected() {
    let (catalogue, densities) = fixture();
    let with_goo = format!(
        "{}\n{}",
        srb_craft()
            .replace("attm = 0", "attm = 0\n        link = goo_20")
            .trim_end(),
        "PART {
        part = goo_20
        persistentId = 20
        pos = 0.3, 2.2, 0
        rot = 0, 0, 0, 1
        istg = -1
        dstg = 0
        modMass = 0
        attm = 1
        srfN = srfAttach,srb_1
    }"
    );
    let craft = Craft::parse(&with_goo, &catalogue).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();
    assert_eq!(assembled.vessel.len(), 2);
    let forest = assembled.vessel.forest();
    assert!(matches!(
        forest.attachments()[1],
        Some(CoreAttachment {
            kind: AttachmentKind::Surface,
            crossfeed: true,
        })
    ));

    // NO_FLOW can only consume a tank on the engine's own part.
    let local_tank_on_surface = with_goo.replace(
        "srfN = srfAttach,srb_1",
        "srfN = srfAttach,srb_1\nRESOURCE {\nname = SolidFuel\namount = 1\nmaxAmount = 1\nflowState = True\n}",
    );
    let local_craft = Craft::parse(&local_tank_on_surface, &catalogue).unwrap();
    let mut local_assembled = assemble(&local_craft, &densities).unwrap();
    let solid_fuel = local_assembled.resource_ids.id_of("SolidFuel").unwrap();
    assert_eq!(
        local_assembled.resources.available(
            &local_assembled.vessel,
            PartId(0),
            solid_fuel,
            RoutingMode::Local,
        ),
        140.0
    );

    let networked_text = craft_text(
        "PART {\npart = booster_1\npersistentId = 1\npos = 0, 2, 0\nrot = 0, 0, 0, 1\nistg = 0\ndstg = 0\nmodMass = 0\nattm = 0\nlink = goo_20\nMODULE {\nname = ModuleEngines\nisEnabled = True\nstagingEnabled = True\nthrustPercentage = 100\n}\n}\nPART {\npart = goo_20\npersistentId = 20\npos = 0.3, 2.2, 0\nrot = 0, 0, 0, 1\nistg = -1\ndstg = 0\nmodMass = 0\nattm = 1\nsrfN = srfAttach,booster_1\nRESOURCE {\nname = LiquidFuel\namount = 1\nmaxAmount = 1\nflowState = True\n}\n}",
    );
    let networked = Craft::parse(&networked_text, &catalogue).unwrap();
    assert_eq!(networked.parts()[1].resources.len(), 1);
    match assemble(&networked, &densities) {
        Err(AssemblyError::SurfaceResourcePort { part: 1 }) => {}
        Err(error) => panic!("unexpected assembly error: {error}"),
        Ok(_) => panic!("surface networked propellant was accepted"),
    }
}

#[test]
fn mixed_propellant_routing_is_rejected_not_guessed() {
    let (catalogue, _) = fixture();
    let densities = ResourceDensities::parse(
        "RESOURCE_DEFINITION {\nname = LiquidFuel\ndensity = 0.005\nflowMode = STACK_PRIORITY_SEARCH\n}\nRESOURCE_DEFINITION {\nname = Oxidizer\ndensity = 0.005\nflowMode = NO_FLOW\n}",
    )
    .unwrap();
    let craft = Craft::parse(
        &craft_text(
            "PART {
        part = booster_30
        persistentId = 30
        pos = 0, 2, 0
        rot = 0, 0, 0, 1
        istg = 0
        dstg = 0
        modMass = 0
        attm = 0
        MODULE {
            name = ModuleEngines
            isEnabled = True
            stagingEnabled = True
            thrustPercentage = 100
        }
    }",
        ),
        &catalogue,
    )
    .unwrap();
    assert!(matches!(
        assemble(&craft, &densities),
        Err(AssemblyError::MixedRoutingModes { part: 0 })
    ));
}

#[test]
fn saved_resource_deviation_from_definition_is_rejected() {
    let (catalogue, densities) = fixture();
    let tampered = srb_craft().replace("amount = 140", "amount = 100");
    let craft = Craft::parse(&tampered, &catalogue).unwrap();
    assert!(matches!(
        assemble(&craft, &densities),
        Err(AssemblyError::ResourceAmountMismatch { part: 0, name })
        if name == "SolidFuel"
    ));
}

#[test]
fn unknown_density_is_rejected() {
    let (catalogue, _) = fixture();
    let densities =
        ResourceDensities::parse("RESOURCE_DEFINITION {\nname = LiquidFuel\ndensity = 0.005\n}")
            .unwrap();
    let craft = Craft::parse(&srb_craft(), &catalogue).unwrap();
    assert!(matches!(
        assemble(&craft, &densities),
        Err(AssemblyError::UnknownDensity { name })
        if name == "SolidFuel"
    ));
}

#[test]
fn resource_ids_are_interned_in_first_use_order() {
    let (catalogue, _) = fixture();
    let craft = Craft::parse(&srb_stack_pod_craft(), &catalogue).unwrap();
    let ids = ResourceIds::from_craft(&craft);
    // Saved resources first (ElectricCharge on the pod, SolidFuel on the srb),
    // then propellant names already interned (SolidFuel is reused).
    assert_eq!(ids.len(), 2);
    assert_eq!(ids.name_of(0), Some("ElectricCharge"));
    assert_eq!(ids.name_of(1), Some("SolidFuel"));
}

#[test]
fn assembled_craft_registers_into_session() {
    let (catalogue, densities) = fixture();
    let craft = Craft::parse(&srb_craft(), &catalogue).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();

    let mut session = Session::new(1.0 / 60.0, 10, 2).unwrap();
    let body = VesselState {
        position: [0.0, 100.0, 0.0],
        velocity: [0.0, 0.0, 0.0],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        inertia: [1.0, 1.0, 1.0],
    };

    let vessel_id = assembled.register_session(&mut session, body).unwrap();
    assert_eq!(session.vessels().len(), 1);
    assert_eq!(
        session.vessel(vessel_id).unwrap().body.position,
        [0.0, 100.0, 0.0]
    );
}

#[test]
fn assembled_craft_session_registration_rejects_invalid_state() {
    let (catalogue, densities) = fixture();
    let craft = Craft::parse(&srb_craft(), &catalogue).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();

    let mut session = Session::new(1.0 / 60.0, 10, 1).unwrap();
    let invalid_body = VesselState {
        position: [0.0, 0.0, 0.0],
        velocity: [0.0, 0.0, 0.0],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        inertia: [-1.0, 1.0, 1.0], // negative inertia is invalid
    };

    assert!(matches!(
        assembled.register_session(&mut session, invalid_body),
        Err(AssemblyError::Session(SessionError::InvalidVesselState))
    ));
    assert_eq!(session.vessels().len(), 0);
}

#[test]
fn assembled_craft_session_registration_rejects_capacity_exceeded() {
    let (catalogue, densities) = fixture();
    let craft = Craft::parse(&srb_craft(), &catalogue).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();

    let mut session = Session::new(1.0 / 60.0, 10, 1).unwrap();
    let body = VesselState {
        position: [0.0, 100.0, 0.0],
        velocity: [0.0, 0.0, 0.0],
        orientation: [1.0, 0.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        inertia: [1.0, 1.0, 1.0],
    };

    let first = assembled.register_session(&mut session, body).unwrap();
    assert_eq!(first.get(), 0);
    assert!(matches!(
        assembled.register_session(&mut session, body),
        Err(AssemblyError::Session(SessionError::VesselCapacityExceeded))
    ));
    assert_eq!(session.vessels().len(), 1);
}
