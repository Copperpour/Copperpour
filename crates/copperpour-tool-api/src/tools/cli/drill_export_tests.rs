use super::*;

/// Non-plated holes must come out as their own Excellon file. The merged
/// default marks them with nothing but an `#@! TA.AperFunction` comment,
/// which most fab-side Excellon readers discard — so a connector flange or
/// mounting hole arrives plated.
#[test]
fn drill_export_separates_plated_from_non_plated_holes() {
    let args = drill_args("/out/gerbers", "/tmp/board.kicad_pcb");
    assert!(
        args.contains(&"--excellon-separate-th"),
        "NPTH holes need their own file: {args:?}"
    );
}

/// `--output` is a directory. Passing a filename makes kicad-cli create a
/// directory with that name and write the real drill files inside it.
#[test]
fn drill_export_output_is_the_directory_it_was_given() {
    let args = drill_args("/out/gerbers", "/tmp/board.kicad_pcb");
    let output = args
        .iter()
        .position(|a| *a == "--output")
        .map(|i| args[i + 1])
        .expect("--output");
    assert_eq!(output, "/out/gerbers");
    assert_eq!(args.last().copied(), Some("/tmp/board.kicad_pcb"));
}

#[tokio::test]
async fn drill_files_are_collected_sorted_and_filtered_by_extension() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["board-PTH.drl", "board-NPTH.drl", "board-drl_map.pdf"] {
        std::fs::write(dir.path().join(name), "non-empty").unwrap();
    }
    let files = drill_files_in(dir.path()).await;
    let names: Vec<_> = files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, ["board-NPTH.drl", "board-PTH.drl"]);
}

/// Some kicad-cli versions read directory-vs-file from the trailing
/// separator alone, so the directory argument carries one.
#[test]
fn drill_output_directory_argument_ends_in_a_separator() {
    let sep = std::path::MAIN_SEPARATOR;
    assert_eq!(
        drill_output_dir_arg("/out/gerbers"),
        format!("/out/gerbers{sep}")
    );
}

/// Already separator-terminated input must not grow a second one, and an
/// empty path must not become a bare separator — that would be the root.
#[test]
fn drill_output_directory_argument_is_idempotent_and_skips_empty() {
    assert_eq!(drill_output_dir_arg("/out/gerbers/"), "/out/gerbers/");
    assert_eq!(drill_output_dir_arg(r"C:\out\gerbers\"), r"C:\out\gerbers\");
    assert_eq!(drill_output_dir_arg(""), "");
}
