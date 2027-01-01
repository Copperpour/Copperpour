use super::*;

#[test]
fn requested_layers_reach_kicad_as_one_csv_argument() {
    let args = gerber_args(
        "/out/gerbers",
        "/tmp/board.kicad_pcb",
        "F.Cu,In1.Cu,B.Cu,F.Mask,B.Mask,Edge.Cuts",
        true,
    );
    let layers = args
        .iter()
        .position(|argument| *argument == "--layers")
        .map(|index| args[index + 1]);
    assert_eq!(layers, Some("F.Cu,In1.Cu,B.Cu,F.Mask,B.Mask,Edge.Cuts"));
    assert_eq!(args.last().copied(), Some("/tmp/board.kicad_pcb"));
}

#[test]
fn empty_layer_selection_keeps_the_flag_absent() {
    let args = gerber_args("/out", "/tmp/board.kicad_pcb", "", false);
    assert!(!args.contains(&"--layers"));
}
