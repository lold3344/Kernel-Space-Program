use ksp_assets::{
    craft::{Attachment, Craft},
    part_catalogue::PartCatalogue,
};
use std::path::PathBuf;

#[test]
#[ignore = "external input: KSP_GAME_ROOT with Squad parts and installed VAB craft"]
fn installed_vab_craft() {
    let root = PathBuf::from(
        std::env::var_os("KSP_GAME_ROOT")
            .expect("set KSP_GAME_ROOT to the game installation, not the scene export"),
    );
    let catalogue = PartCatalogue::load(root.join("GameData/Squad/Parts")).unwrap();
    let densities = ksp_assets::craft::ResourceDensities::load(
        root.join("GameData/Squad/Resources/ResourcesGeneric.cfg"),
    )
    .unwrap();
    let legacy = PartCatalogue::load(root.join("GameData/Squad/zDeprecated/Parts")).unwrap();
    let combined = catalogue.clone().with_fallback(legacy).unwrap();
    for (file, count, stacks, engines, dry, wet, catalogue) in [
        ("Jumping Flea", 8, 2, 1, 1.48, 2.57, &catalogue),
        ("Kerbal 1", 33, 12, 4, 6.1225, 18.7675, &combined),
    ] {
        let craft = Craft::load(root.join(format!("Ships/VAB/{file}.craft")), catalogue).unwrap();
        let mass = craft.mass(&densities).unwrap();
        assert!((mass.dry_tonnes - dry).abs() < 1e-9, "{file}: {mass:?}");
        assert!((mass.total_tonnes - wet).abs() < 1e-9, "{file}: {mass:?}");
        let parts = craft.parts();
        let root = &parts[craft.assembly_order()[0]];
        let stack_count = parts
            .iter()
            .filter(|p| matches!(p.attachment, Some((_, Attachment::Stack { .. }))))
            .count();
        let engine_count: usize = parts.iter().map(|p| p.engines.len()).sum();
        eprintln!(
            "{file} {}: {} parts, {stack_count} stack links, {engine_count} engines, {mass:?}",
            craft.version,
            parts.len()
        );
        if file == "Jumping Flea" {
            let booster = parts.iter().find(|p| !p.engines.is_empty()).unwrap();
            assert_eq!(booster.inverse_stage, 1);
            assert_eq!(booster.definition.engines[0].throttle_locked, Some(true));
            assert_eq!(booster.resources[0].store.name, "SolidFuel");
        } else {
            let legacy_count = parts
                .iter()
                .filter(|p| {
                    p.definition
                        .source
                        .components()
                        .any(|c| c.as_os_str() == "zDeprecated")
                })
                .count();
            assert_eq!(legacy_count, 4);
            assert_eq!(
                parts
                    .iter()
                    .flat_map(|p| &p.engines)
                    .filter(|e| e.thrust_percentage == 50.0)
                    .count(),
                2
            );
        }
        assert_eq!(parts.len(), count);
        assert_eq!(root.definition.name, "mk1pod_v2");
        assert_eq!(stack_count, stacks);
        assert_eq!(engine_count, engines);
    }
}
