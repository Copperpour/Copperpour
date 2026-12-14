// Pre-seed lib_symbols so ensure_lib_symbol short-circuits without KiCad
// (precedent: sch_components.rs add_schematic_component_hides_power_reference).
const DEVICE_R: &str = "    (symbol \"Device:R\"\n      (property \"Reference\" \"R\" (at 0 0 0))\n      (property \"Value\" \"R\" (at 0 0 0))\n    )\n";
const DEVICE_WITH_DEFAULTS: &str = "    (symbol \"Device:WITH_DEFAULTS\"\n      (property \"Reference\" \"U\" (at 0 0 0))\n      (property \"Value\" \"Library Default\" (at 0 0 0))\n      (property \"Footprint\" \"Package_DIP:DIP-8_W7.62mm\" (at 0 0 0) hide)\n    )\n";

pub fn seeded_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("place.kicad_sch");
    std::fs::write(
            &path,
            format!(
                "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n{DEVICE_R}{DEVICE_WITH_DEFAULTS}  )\n)\n"
            ),
        )
        .unwrap();
    (dir, path)
}
