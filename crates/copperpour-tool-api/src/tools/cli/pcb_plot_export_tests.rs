use super::*;

#[test]
fn layers_are_one_comma_separated_argument_for_kicad_10() {
    let args = single_file_pcb_export_args(
        "svg",
        "/out/board.svg",
        &["F.Cu", "F.Paste", "F.SilkS", "Edge.Cuts"],
        false,
        "/tmp/board.kicad_pcb",
    )
    .unwrap();

    assert_eq!(args.iter().filter(|arg| *arg == "--layers").count(), 1);
    let layers = args
        .iter()
        .position(|arg| arg == "--layers")
        .map(|index| args[index + 1].as_str());
    assert_eq!(layers, Some("F.Cu,F.Paste,F.SilkS,Edge.Cuts"));
}

#[test]
fn file_output_uses_single_mode_and_refuses_empty_layers() {
    let args = single_file_pcb_export_args(
        "pdf",
        "/out/board.pdf",
        &["F.Cu"],
        false,
        "/tmp/board.kicad_pcb",
    )
    .unwrap();

    assert!(args.iter().any(|arg| arg == "--mode-single"));
    assert_eq!(
        args.last().map(String::as_str),
        Some("/tmp/board.kicad_pcb")
    );
    assert!(
        single_file_pcb_export_args("pdf", "/out/board.pdf", &[], false, "/tmp/board.kicad_pcb",)
            .is_err()
    );
}

#[test]
fn black_and_white_reaches_both_single_file_plotters() {
    for format in ["pdf", "svg"] {
        let args = single_file_pcb_export_args(
            format,
            "/out/board.plot",
            &["F.Cu"],
            true,
            "/tmp/board.kicad_pcb",
        )
        .unwrap();
        assert!(args.iter().any(|argument| argument == "--black-and-white"));
    }
}

#[test]
fn cli_failures_include_stdout_and_stderr_diagnostics() {
    assert_eq!(
        cli_failure_diagnostics(b"Duplicate argument --layers\n", b""),
        "stdout:\nDuplicate argument --layers"
    );
    assert_eq!(
        cli_failure_diagnostics(b"usage text", b"fatal detail"),
        "stdout:\nusage text\nstderr:\nfatal detail"
    );
    assert_eq!(cli_failure_diagnostics(b"", b""), "no diagnostic output");
}
