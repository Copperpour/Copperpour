use super::*;

fn flag<'a>(args: &'a [&str], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|argument| *argument == name)
        .map(|index| args[index + 1])
}

#[test]
fn csv_units_and_side_reach_kicad_cli() {
    let args = position_args(
        "/out/positions.csv",
        "/tmp/board.kicad_pcb",
        "csv",
        "mm",
        "back",
        false,
    );
    assert_eq!(flag(&args, "--format"), Some("csv"));
    assert_eq!(flag(&args, "--units"), Some("mm"));
    assert_eq!(flag(&args, "--side"), Some("back"));
    assert_eq!(args.last().copied(), Some("/tmp/board.kicad_pcb"));
}

#[test]
fn gerber_position_export_does_not_claim_a_units_flag() {
    let args = position_args(
        "/out/positions.gbr",
        "/tmp/board.kicad_pcb",
        "gerber",
        "mm",
        "front",
        false,
    );
    assert_eq!(flag(&args, "--format"), Some("gerber"));
    assert_eq!(flag(&args, "--side"), Some("front"));
    assert_eq!(flag(&args, "--units"), None);
}

#[test]
fn dnp_exclusion_reaches_kicad_cli_only_when_requested() {
    let excluded = position_args(
        "/out/positions.csv",
        "/board.kicad_pcb",
        "csv",
        "mm",
        "both",
        true,
    );
    let included = position_args(
        "/out/positions.csv",
        "/board.kicad_pcb",
        "csv",
        "mm",
        "both",
        false,
    );
    assert!(excluded.contains(&"--exclude-dnp"));
    assert!(!included.contains(&"--exclude-dnp"));
}
