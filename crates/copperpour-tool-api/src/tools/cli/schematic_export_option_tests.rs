use super::*;

#[test]
fn svg_theme_and_monochrome_flags_reach_kicad() {
    let options = SchematicSvgOptions {
        black_and_white: true,
        theme: Some("Solarized Dark"),
    };
    let args = schematic_svg_args("/out", "/tmp/design.kicad_sch", &options, None);

    assert!(args.contains(&"--black-and-white"));
    let theme = args
        .iter()
        .position(|argument| *argument == "--theme")
        .map(|index| args[index + 1]);
    assert_eq!(theme, Some("Solarized Dark"));
    assert_eq!(args.last().copied(), Some("/tmp/design.kicad_sch"));
}

#[test]
fn pdf_can_limit_the_export_to_the_root_sheet() {
    let options = SchematicPdfOptions {
        black_and_white: true,
        all_sheets: false,
    };
    let args = schematic_pdf_args("/out/design.pdf", "/tmp/design.kicad_sch", &options, None);

    assert!(args.contains(&"--black-and-white"));
    let pages = args
        .iter()
        .position(|argument| *argument == "--pages")
        .map(|index| args[index + 1]);
    assert_eq!(pages, Some("1"));
}

#[test]
fn schematic_defaults_leave_kicad_theme_and_page_selection_alone() {
    let svg_options = SchematicSvgOptions::default();
    let svg = schematic_svg_args("/out", "/tmp/design.kicad_sch", &svg_options, None);
    assert!(!svg.contains(&"--black-and-white"));
    assert!(!svg.contains(&"--theme"));

    let pdf_options = SchematicPdfOptions::default();
    let pdf = schematic_pdf_args(
        "/out/design.pdf",
        "/tmp/design.kicad_sch",
        &pdf_options,
        None,
    );
    assert!(!pdf.contains(&"--black-and-white"));
    assert!(!pdf.contains(&"--pages"));
}
