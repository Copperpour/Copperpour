use super::*;

/// Custom schematic fields are the whole point of a fab BOM: without
/// `--fields` kicad-cli emits only Reference,Value,Footprint,QUANTITY,DNP
/// and an MPN column never reaches the manufacturer.
#[test]
fn requested_fields_and_labels_reach_kicad_cli() {
    let options = BomOptions {
        fields: Some("Reference,Value,Footprint,MPN,${QUANTITY}"),
        labels: Some("Refs,Value,Footprint,MPN,Qty"),
        group_by: Some("Value,Footprint"),
        exclude_dnp: false,
    };
    let args = bom_args("/out/bom.csv", "/tmp/board.kicad_sch", &options);
    let flag = |name: &str| {
        args.iter()
            .position(|a| *a == name)
            .map(|i| args[i + 1])
            .unwrap_or_else(|| panic!("{name} missing from {args:?}"))
    };
    assert_eq!(
        flag("--fields"),
        "Reference,Value,Footprint,MPN,${QUANTITY}"
    );
    assert_eq!(flag("--labels"), "Refs,Value,Footprint,MPN,Qty");
    assert_eq!(flag("--group-by"), "Value,Footprint");
    assert_eq!(flag("--output"), "/out/bom.csv");
    assert_eq!(args.last().copied(), Some("/tmp/board.kicad_sch"));
}

/// `exclude_dnp` has been in the export_bom schema (default true) since the
/// tool shipped, but the handler never read it and the flag was never sent.
#[test]
fn exclude_dnp_is_passed_only_when_asked_for() {
    let on = BomOptions {
        exclude_dnp: true,
        ..Default::default()
    };
    assert!(bom_args("/out/bom.csv", "/s.kicad_sch", &on).contains(&"--exclude-dnp"));

    let off = BomOptions::default();
    assert!(!bom_args("/out/bom.csv", "/s.kicad_sch", &off).contains(&"--exclude-dnp"));
}

/// Defaults must reproduce the previous argv exactly, so a caller that
/// wants KiCAD's own BOM keeps getting it.
#[test]
fn default_options_are_the_bare_kicad_cli_invocation() {
    let args = bom_args("/out/bom.csv", "/s.kicad_sch", &BomOptions::default());
    assert_eq!(
        args,
        [
            "sch",
            "export",
            "bom",
            "--output",
            "/out/bom.csv",
            "/s.kicad_sch"
        ]
    );
}

/// JLCPCB compares individual BOM references with individual CPL rows; a
/// KiCad range such as C3-C18 is one opaque, unmatched designator there.
#[test]
fn an_empty_reference_range_delimiter_reaches_kicad_cli() {
    let options = BomOptions::default();
    let args =
        bom_args_with_ref_range_delimiter("/out/bom.csv", "/s.kicad_sch", &options, Some(""));
    let index = args
        .iter()
        .position(|arg| *arg == "--ref-range-delimiter")
        .expect("range delimiter flag");
    assert_eq!(args[index + 1], "");

    let without_guard = bom_args("/out/bom.csv", "/s.kicad_sch", &BomOptions::default());
    assert!(!without_guard.contains(&"--ref-range-delimiter"));
}
