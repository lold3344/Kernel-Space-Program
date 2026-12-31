use ksp_assets::{craft::Craft, part_catalogue::PartCatalogue};
use ksp_core::assembly::assemble;
use std::path::PathBuf;

#[test]
#[ignore = "external input: KSP_GAME_ROOT with Squad parts, resources, and installed VAB craft"]
fn installed_jumping_flea_assembles_into_core_stores() {
    let root = PathBuf::from(
        std::env::var_os("KSP_GAME_ROOT")
            .expect("set KSP_GAME_ROOT to the game installation, not the scene export"),
    );
    let catalogue = PartCatalogue::load(root.join("GameData/Squad/Parts")).unwrap();
    let densities = ksp_assets::craft::ResourceDensities::load(
        root.join("GameData/Squad/Resources/ResourcesGeneric.cfg"),
    )
    .unwrap();
    let craft = Craft::load(root.join("Ships/VAB/Jumping Flea.craft"), &catalogue).unwrap();
    let mass = craft.mass(&densities).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();

    assert_eq!(assembled.vessel.len(), 8);
    assert_eq!(assembled.propulsion.len(), 1);
    assert_eq!(assembled.engines.len(), 1);
    assert!((assembled.dry_mass - mass.dry_tonnes).abs() < 1e-9);
    assert!((assembled.resource_mass - mass.resource_tonnes).abs() < 1e-9);
    assert!((assembled.total_mass() - mass.total_tonnes).abs() < 1e-9);
}

#[test]
#[ignore = "external input: KSP_GAME_ROOT with Squad parts, legacy fallback, resources, and installed VAB craft"]
fn installed_kerbal_one_assembles_with_explicit_legacy_fallback() {
    let root = PathBuf::from(
        std::env::var_os("KSP_GAME_ROOT")
            .expect("set KSP_GAME_ROOT to the game installation, not the scene export"),
    );
    let current = PartCatalogue::load(root.join("GameData/Squad/Parts")).unwrap();
    let legacy = PartCatalogue::load(root.join("GameData/Squad/zDeprecated/Parts")).unwrap();
    let catalogue = current.with_fallback(legacy).unwrap();
    let densities = ksp_assets::craft::ResourceDensities::load(
        root.join("GameData/Squad/Resources/ResourcesGeneric.cfg"),
    )
    .unwrap();
    let craft = Craft::load(root.join("Ships/VAB/Kerbal 1.craft"), &catalogue).unwrap();
    let mass = craft.mass(&densities).unwrap();
    let assembled = assemble(&craft, &densities).unwrap();

    assert_eq!(assembled.vessel.len(), 33);
    assert_eq!(assembled.propulsion.len(), 4);
    assert_eq!(assembled.engines.len(), 4);
    assert!((assembled.dry_mass - mass.dry_tonnes).abs() < 1e-9);
    assert!((assembled.resource_mass - mass.resource_tonnes).abs() < 1e-9);
    assert!((assembled.total_mass() - mass.total_tonnes).abs() < 1e-9);
}
