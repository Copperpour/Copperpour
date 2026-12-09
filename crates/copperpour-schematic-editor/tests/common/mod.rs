//! Helpers shared by the round-trip tests.

use copperpour_schematic_editor::Schematic;

/// Loads `src` as a sheet, saves it back to a new file and returns that file's text.
pub fn round_trip(src: &str) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let input = dir.path().join("in.kicad_sch");
    let output = dir.path().join("out.kicad_sch");
    std::fs::write(&input, src).expect("write fixture");
    Schematic::load(&input)
        .expect("load")
        .save(&output)
        .expect("save");
    std::fs::read_to_string(&output).expect("read back")
}
