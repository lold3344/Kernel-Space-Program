use super::*;

const SYNTHETIC_PARTS: &str = "
PART {
    name = hub_a
    mass = 2
    node_stack_out = 1,0,0,1,0,0
}
PART {
    name = unit
    mass = 1
    node_stack_in = -1,0,0,-1,0,0
    node_attach = 0,0,0,0,1,0
    RESOURCE {
        name = testStore
        amount = 10
        maxAmount = 10
    }
}";

fn synthetic_part(instance: &str, id: u32, attachment: &str) -> String {
    format!(
        "PART {{
        part = {instance}
        persistentId = {id}
        pos = 3,2,1
        rot = 0,0,0,1
        istg = -1
        dstg = 0
        modMass = 0
        {attachment}
    }}\n"
    )
}

fn synthetic_craft() -> String {
    let mut text = String::from("\u{feff}ship = synthetic\nversion = test\ntype = VAB\n");
    text += &synthetic_part("unit_2", 21, "attm = 0\nattN = in,hub.a_1_-2|0|0");
    text += &synthetic_part(
        "hub.a_1",
        22,
        "attm = 0\nlink = unit_3\nlink = unit_2\nattN = out,unit_2_1|0|0",
    );
    text += &synthetic_part(
        "unit_3",
        23,
        "attm = 1\nresPri = 3\nsrfN = srfAttach,hub.a_1\nRESOURCE {\nname = testStore\namount = 2\nmaxAmount = 10\nflowState = False\nflowMode = In\n}",
    );
    text
}

#[test]
fn out_of_order_links_preserve_identity_offsets_and_saved_resources() {
    let catalogue = PartCatalogue::synthetic(SYNTHETIC_PARTS).unwrap();
    let text = synthetic_craft().replacen("modMass = 0", "modMass = 0.5", 1);
    let craft = Craft::parse(&text, &catalogue).unwrap();
    assert_eq!(craft.assembly_order(), [1, 2, 0]);
    let parts = craft.parts();
    assert_eq!(parts[1].definition.name, "hub_a");
    assert_eq!(parts[1].persistent_id, 22);
    assert_eq!(parts[1].position, [3., 2., 1.]);
    assert_eq!(parts[1].rotation_xyzw, [0., 0., 0., 1.]);
    let Some((1, Attachment::Stack { parent, child })) = &parts[0].attachment else {
        panic!("missing stack")
    };
    assert_eq!(child.offset, [-2., 0., 0.]);
    assert_eq!(parent.offset, [1., 0., 0.]);
    assert!(matches!(
        parts[2].attachment,
        Some((1, Attachment::Surface))
    ));
    assert!(!parts[2].resources[0].flow_state);
    assert_eq!(parts[2].resource_priority_offset, 3);
    assert_eq!(parts[2].resources[0].flow_mode, SavedFlowMode::In);
    let densities =
        ResourceDensities::parse("RESOURCE_DEFINITION { name = testStore\ndensity = 0.25 }")
            .unwrap();
    assert_eq!(
        craft.mass(&densities).unwrap(),
        CraftMass {
            dry_tonnes: 4.5,
            resource_tonnes: 0.5,
            total_tonnes: 5.
        }
    );
}

#[test]
fn rejects_ambiguous_or_unresolved_references_and_invalid_saved_values() {
    let catalogue = PartCatalogue::synthetic(SYNTHETIC_PARTS).unwrap();
    let valid = synthetic_craft();
    for (from, to, reason) in [
        ("part = unit_2", "part = missing_2", "unknown part"),
        ("part = unit_2", "part = unit_1", "duplicate instance"),
        (
            "persistentId = 23",
            "persistentId = 21",
            "duplicate persistentId",
        ),
        ("link = unit_3", "link = unit_4", "unknown link"),
        ("link = unit_3", "link = unit_2", "repeated parent"),
        ("link = unit_3", "link = hub.a_1", "self"),
        ("link = unit_3", "", "multiple roots"),
        ("attN = in,", "attN = missing,", "unknown stack"),
        ("attN = out,unit_2_1|0|0", "", "missing parent attN"),
        (
            "attN = out,unit_2_1|0|0",
            "attN = out,unit_2_1|0|0\nattN = out,unit_3_1|0|0",
            "reused stack",
        ),
        ("srfAttach,hub.a_1", "srfAttach,unit_2", "invalid surface"),
        ("-2|0|0", "-2|NaN|0", "finite"),
        ("pos = 3,2,1", "pos = 3,2", "short pos"),
        ("rot = 0,0,0,1", "rot = 0,0,0,0", "non-unit"),
        ("istg = -1", "istg = -2", "invalid istg"),
        ("amount = 2", "amount = 11", "amount bounds"),
        ("amount = 2", "amount = 1\namount = 2", "duplicate amount"),
    ] {
        let error = Craft::parse(&valid.replacen(from, to, 1), &catalogue).unwrap_err();
        assert!(error.contains(reason), "{from} -> {to}: {error}");
    }
}

#[test]
fn rejects_cycle_even_when_there_is_one_valid_root() {
    let catalogue = PartCatalogue::synthetic(SYNTHETIC_PARTS).unwrap();
    let mut text = synthetic_craft();
    text += &synthetic_part("unit_4", 24, "link = unit_5");
    text += &synthetic_part("unit_5", 25, "link = unit_4");
    assert_eq!(
        Craft::parse(&text, &catalogue).unwrap_err(),
        "disconnected cycle"
    );
}

#[test]
fn fallback_cannot_shadow_current_or_alias_another_name() {
    let current = PartCatalogue::synthetic(SYNTHETIC_PARTS).unwrap();
    let legacy =
        PartCatalogue::synthetic("PART { name = unit\nmass = 90 }\nPART { name = old }").unwrap();
    let combined = current.with_fallback(legacy).unwrap();
    assert_eq!(combined.get("unit").unwrap().mass, Some(1.));
    assert_eq!(combined.get("old").unwrap().mass, None);
    let alias = PartCatalogue::synthetic("PART { name = hub.a }").unwrap();
    assert!(combined.with_fallback(alias).is_err());
}

#[test]
fn mass_does_not_guess_missing_or_overflowing_data() {
    let cfg = "RESOURCE_DEFINITION { name = testStore\ndensity = 0 }";
    assert!(ResourceDensities::parse(&cfg.repeat(2)).is_err());
    assert!(ResourceDensities::parse(&cfg.replace("= 0", "= -1")).is_err());
    let catalogue = PartCatalogue::synthetic(SYNTHETIC_PARTS).unwrap();
    let craft = Craft::parse(&synthetic_craft(), &catalogue).unwrap();
    let zero = ResourceDensities::parse(cfg).unwrap();
    assert_eq!(craft.mass(&zero).unwrap().resource_tonnes, 0.0);
    for bad in [
        cfg.replace("testStore", "other"),
        cfg.replace("= 0", "= 1e308"),
    ] {
        assert!(
            craft
                .mass(&ResourceDensities::parse(&bad).unwrap())
                .is_err()
        );
    }
    let missing = PartCatalogue::synthetic(&SYNTHETIC_PARTS.replace("mass = 2", "")).unwrap();
    assert!(
        Craft::parse(&synthetic_craft(), &missing)
            .unwrap()
            .mass(&zero)
            .is_err()
    );
}
