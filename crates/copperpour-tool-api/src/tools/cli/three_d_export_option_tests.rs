use super::*;

#[test]
fn unspecified_models_are_excluded_by_default() {
    let args = export_3d_args("/tmp/board.kicad_pcb", "/out/board.step", "step", false).unwrap();
    assert!(args.contains(&"--no-unspecified"));
}

#[test]
fn including_unspecified_models_omits_the_exclusion_flag() {
    let args = export_3d_args("/tmp/board.kicad_pcb", "/out/board.wrl", "vrml", true).unwrap();
    assert!(!args.contains(&"--no-unspecified"));
}
