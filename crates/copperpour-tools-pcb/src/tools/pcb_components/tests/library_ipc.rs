use super::fallback::{EMPTY_BOARD, count_parens, fallback_fixture, library_footprint};
use super::*;

// ─── board_lib_id / helpers (ported from PR #66) ──────────────────────────

/// `board_lib_id` for a path, with the library file's declared name.
fn id_for(path: &str, declared: &str) -> String {
    board_lib_id(path, Path::new(path), declared)
}

#[test]
fn board_lib_id_never_yields_a_filesystem_path() {
    // A Library:Footprint id is already what the board wants.
    assert_eq!(
        board_lib_id("Resistor_SMD:R_0805", Path::new("/ignored"), "R_0805"),
        "Resistor_SMD:R_0805"
    );
    // A path in a .pretty library takes the nickname from its directory.
    assert_eq!(
        id_for(
            "/nonexistent/kicad/footprints/Resistor_SMD.pretty/R_0805.kicad_mod",
            "R_0805"
        ),
        "Resistor_SMD:R_0805"
    );
    // Loose file: no nickname to recover, so it keeps the name the library
    // file declares — unlinked, but a valid name rather than a path.
    assert_eq!(
        id_for("/nonexistent/scratch/R_0805.kicad_mod", "R_0805_2012Metric"),
        "R_0805_2012Metric"
    );
}

#[test]
fn a_path_like_declared_name_falls_back_to_the_file_stem() {
    // A malformed library file naming itself with a path must not smuggle
    // that path into the board through the fallback branch.
    assert_eq!(
        id_for(
            "/nonexistent/scratch/R_0805.kicad_mod",
            "/tmp/other/R.kicad_mod"
        ),
        "R_0805"
    );
    assert_eq!(
        id_for("/nonexistent/scratch/R_0805.kicad_mod", r"C:\x\R.kicad_mod"),
        "R_0805"
    );
    // An empty declared name is no better than a path.
    assert_eq!(
        id_for("/nonexistent/scratch/R_0805.kicad_mod", ""),
        "R_0805"
    );
}

#[test]
fn pretty_suffix_matching_ignores_case() {
    // Windows and macOS filesystems are case-insensitive, so Foo.Pretty and
    // Foo.pretty are the same directory to KiCad.
    assert_eq!(
        pretty_dir_nickname(Path::new("/libs/Resistor_SMD.Pretty")),
        Some("Resistor_SMD".into())
    );
    assert_eq!(
        pretty_dir_nickname(Path::new("/libs/Resistor_SMD.pretty")),
        Some("Resistor_SMD".into())
    );
    // A bare ".pretty" leaves no nickname behind.
    assert_eq!(pretty_dir_nickname(Path::new("/libs/.pretty")), None);
    assert_eq!(pretty_dir_nickname(Path::new("/libs/plain")), None);
}

#[test]
fn a_board_edit_must_stay_one_kicad_pcb_form() {
    assert!(check_single_board_form("(kicad_pcb (version 20241229))").is_ok());
    assert!(check_single_board_form("\n  (kicad_pcb (version 1))\n\n").is_ok());

    // Truncated — the bug this guard exists for.
    assert!(check_single_board_form("(kicad_pcb (version 1)").is_err());
    // Leading garbage would otherwise be skipped by find_balanced_block.
    assert!(check_single_board_form("garbage(kicad_pcb (version 1))").is_err());
    // A second form after the root is not one board.
    assert!(check_single_board_form("(kicad_pcb (version 1))(extra)").is_err());
    // Well-formed, but not a board.
    assert!(check_single_board_form("(not_a_board (version 1))").is_err());
}

#[test]
fn pad_angles_absorb_the_footprint_rotation() {
    // KiCad stores each pad's absolute orientation: a footprint placed at
    // -90 carries 270 on its pads, while pad positions stay in unrotated
    // footprint-local coordinates.
    let out = apply_rotation_to_children(&library_footprint(), -90.0);
    assert!(out.contains("(at -0.9125 0 270)"), "{out}");
    // Position is unchanged; only the angle was added.
    assert!(
        !out.contains("(at 0 -0.9125"),
        "pad position must not rotate"
    );
}

#[test]
fn text_angles_are_kept_readable_in_file_fallback() {
    // A -90 footprint would put text at 270, which reads upside down, so
    // KiCad flips it by 180 to 90 — matching what pcbnew writes.
    let out = apply_rotation_to_children(&library_footprint(), -90.0);
    assert!(out.contains("(at 0 -1.65 90)"), "reference text:\n{out}");
    assert!(out.contains("(at 0 1.65 90)"), "value text:\n{out}");
}

#[test]
fn zero_rotation_is_written_without_an_angle() {
    assert_eq!(format_at(1.5, -2.0, 0.0), "(at 1.5 -2)");
    assert_eq!(format_at(0.0, 0.0, 90.0), "(at 0 0 90)");
}

#[test]
fn rotate_at_block_rejects_non_positional_at() {
    assert!(rotate_at_block("(at)", 90.0, false).is_none());
    assert!(rotate_at_block("(atomic 1 2)", 90.0, false).is_none());
    assert!(rotate_at_block("(at 1 2 3 4)", 90.0, false).is_none());
}

#[test]
fn indent_block_reimposes_one_line_ending() {
    // A CRLF library footprint going into an LF board and the reverse:
    // whichever the destination uses is what comes out.
    assert_eq!(indent_block("a\r\nb", "\t", "\n"), "\ta\n\tb");
    assert_eq!(indent_block("a\nb", "\t", "\r\n"), "\ta\r\n\tb");
}

#[test]
fn sexp_strings_are_escaped_and_quoted() {
    // Input characters:  a " b \ c
    let input = ['a', '"', 'b', '\\', 'c'].iter().collect::<String>();
    let expected = ['"', 'a', '\\', '"', 'b', '\\', '\\', 'c', '"']
        .iter()
        .collect::<String>();
    assert_eq!(quote_sexp_string(&input), expected);
    assert_eq!(quote_sexp_string("plain"), "\"plain\"");
}

#[test]
fn name_span_covers_the_quoted_header_name() {
    let content = library_footprint();
    let span = footprint_name_span(&content).expect("header not found");
    assert_eq!(&content[span], "\"R_0805_2012Metric\"");
}

#[test]
fn reference_substitution_targets_the_reference_property_only() {
    let mut out = library_footprint();
    replace_reference(&mut out, "R42").unwrap();
    assert!(out.contains("(property \"Reference\" \"R42\""), "{out}");
    assert!(
        out.contains("(property \"Value\" \"R_0805_2012Metric\""),
        "Value must be untouched:\n{out}"
    );
    assert!(!out.contains("REF**"));
}

/// KiCad 10's own `Capacitor_SMD:C_0603_1608Metric`, byte for byte: a
/// mounting attribute, description, keywords and a 3D model — everything
/// `place_component` used to drop on the way to the board.
const C_0603: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
);

/// The same footprint with a non-trivial model transform, to prove the
/// transform is carried rather than defaulted.
fn c_0603_with_moved_model() -> String {
    C_0603.replacen("(xyz 0 0 0)", "(xyz 0.1 0 0)", 1).replacen(
        "\t\t(rotate\n\t\t\t(xyz 0 0 0)",
        "\t\t(rotate\n\t\t\t(xyz 0 0 270)",
        1,
    )
}

/// A project registering `Capacitor_SMD` with `footprint` as its
/// `C_0603_1608Metric`, plus an empty board.
fn capacitor_fixture(dir: &Path, footprint: &str) -> std::path::PathBuf {
    let pretty = dir.join("Capacitor_SMD.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join("C_0603_1608Metric.kicad_mod"), footprint).unwrap();
    library_fixture(dir, "Capacitor_SMD", &pretty)
}

/// A project registering `pretty` as `nickname`, plus an empty board.
pub(super) fn library_fixture(dir: &Path, nickname: &str, pretty: &Path) -> std::path::PathBuf {
    std::fs::write(
        dir.join("fp-lib-table"),
        format!(
            "(fp_lib_table\n\t(version 7)\n\t(lib (name \"{nickname}\") (type \"KiCad\") (uri \"{}\") (options \"\") (descr \"\"))\n)\n",
            pretty.to_string_lossy()
        ),
    )
    .unwrap();
    let board = dir.join("b.kicad_pcb");
    std::fs::write(&board, EMPTY_BOARD).unwrap();
    board
}

#[test]
fn the_ipc_item_carries_the_librarys_models_attributes_and_description() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    let tmp = tempfile::tempdir().unwrap();
    let source = c_0603_with_moved_model();
    capacitor_fixture(tmp.path(), &source);
    let prepared = PreparedFootprintPlacement::from_library(
        &source,
        "Capacitor_SMD:C_0603_1608Metric",
        "C1",
        None,
        10.0,
        20.0,
        0.0,
        "F.Cu",
        Some(tmp.path()),
    )
    .unwrap();
    let item = prepared
        .ipc_item(
            "Capacitor_SMD:C_0603_1608Metric",
            "C1",
            10.0,
            20.0,
            crate::tools::library_footprint::CarriedByKiCad::ALL,
        )
        .unwrap();
    let footprint = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
    assert_eq!(
        footprint.attributes.unwrap().mounting_style,
        board::FootprintMountingStyle::FmsSmd as i32
    );
    let definition = footprint.definition.unwrap();
    let described = definition.attributes.unwrap();
    assert!(described.description.starts_with("Capacitor SMD 0603"));
    assert_eq!(described.keywords, "capacitor");
    let models: Vec<board::Footprint3DModel> = definition
        .items
        .iter()
        .filter(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.Footprint3DModel"))
        .map(|item| board::Footprint3DModel::decode(item.value.as_slice()).unwrap())
        .collect();
    assert_eq!(models.len(), 1, "the library's model must reach the board");
    assert_eq!(
        models[0].filename,
        "${KICAD10_3DMODEL_DIR}/Capacitor_SMD.3dshapes/C_0603_1608Metric.step"
    );
    assert_eq!(models[0].offset.unwrap().x_nm, 0.1);
    assert_eq!(models[0].rotation.unwrap().z_nm, 270.0);
}

#[test]
fn a_back_side_part_is_built_on_the_front_at_the_negated_rotation() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    let tmp = tempfile::tempdir().unwrap();
    capacitor_fixture(tmp.path(), C_0603);
    let prepared = PreparedFootprintPlacement::from_library(
        C_0603,
        "Capacitor_SMD:C_0603_1608Metric",
        "C1",
        None,
        10.0,
        20.0,
        30.0,
        "B.Cu",
        Some(tmp.path()),
    )
    .unwrap();
    // KiCad's top-bottom flip negates the orientation about the anchor,
    // so the F.Cu copy is built at -30 to land at 30 on B.Cu.
    let item = prepared
        .ipc_item(
            "Capacitor_SMD:C_0603_1608Metric",
            "C1",
            10.0,
            20.0,
            crate::tools::library_footprint::CarriedByKiCad::ALL,
        )
        .unwrap();
    let footprint = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
    assert_eq!(footprint.layer, board::BoardLayer::BlFCu as i32);
    assert_eq!(footprint.orientation.unwrap().value_degrees, -30.0);
    // The closed-board copy is mirrored by the flip_component code path.
    let block = prepared
        .file_block(copperpour_ipc::transform::FootprintZoneFrame::Board)
        .unwrap();
    assert!(block.contains("(layer \"B.Cu\")"), "{block}");
    assert!(block.contains("(at 10 20 30)"), "{block}");
}

/// The Reference and Value the IPC item carries are the ones KiCad 10.0.6
/// gives the stock C_0603 placed from its library at 0° and 180° on F.Cu
/// (`c_0603_ipc.README.md`): the library's layer, visibility, font,
/// stroke, line spacing and keep-upright, placed as KiCad places them
/// (#157). Only what KiCad assigns itself is left out of the comparison.
#[test]
fn the_ipc_item_carries_the_reference_and_value_kicad_places() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    let tmp = tempfile::tempdir().unwrap();
    capacitor_fixture(tmp.path(), C_0603);
    let comparable = |field: &Option<board::Field>| {
        let mut field = field.clone().expect("the footprint has the field");
        field.id = None;
        let text = field.text.as_mut().unwrap();
        text.id = None;
        text.parent = None;
        field
    };
    let text_of = |field: &Option<board::Field>| {
        field
            .as_ref()
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .text
            .clone()
    };
    for capture in [
        &include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/c_0603_loaded_front_0.ipc.bin"
        )[..],
        &include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/c_0603_loaded_front_180.ipc.bin"
        )[..],
    ] {
        let kicad = board::FootprintInstance::decode(capture).unwrap();
        let (reference, value) = (text_of(&kicad.reference_field), text_of(&kicad.value_field));
        let position = kicad.position.unwrap();
        let x = copperpour_ipc::builders::nm_to_mm(position.x_nm);
        let y = copperpour_ipc::builders::nm_to_mm(position.y_nm);
        let rotation = kicad.orientation.unwrap().value_degrees;
        let prepared = PreparedFootprintPlacement::from_library(
            C_0603,
            "Capacitor_SMD:C_0603_1608Metric",
            &reference,
            Some(&value),
            x,
            y,
            rotation,
            "F.Cu",
            Some(tmp.path()),
        )
        .unwrap();
        let item = prepared
            .ipc_item(
                "Capacitor_SMD:C_0603_1608Metric",
                &reference,
                x,
                y,
                crate::tools::library_footprint::CarriedByKiCad::ALL,
            )
            .unwrap();
        let built = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
        assert_eq!(
            comparable(&built.reference_field),
            comparable(&kicad.reference_field),
            "Reference at {rotation}°"
        );
        assert_eq!(
            comparable(&built.value_field),
            comparable(&kicad.value_field),
            "Value at {rotation}°"
        );
        let definition = built.definition.unwrap();
        assert_eq!(definition.reference_field, built.reference_field);
        assert_eq!(definition.value_field, built.value_field);
    }
}

/// The library's custom property (`KiLib_Generator` on the stock C_0603)
/// reaches the IPC item as KiCad 10.0.6 places it from the library at 0°
/// and 180° on F.Cu (`c_0603_ipc.README.md`). Without it, a library
/// refresh right after placing reports `metadata` changed.
#[test]
fn the_ipc_item_carries_the_custom_properties_kicad_places() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    let tmp = tempfile::tempdir().unwrap();
    capacitor_fixture(tmp.path(), C_0603);
    let custom_fields = |definition: &board::Footprint| {
        definition
            .items
            .iter()
            .filter(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.Field"))
            .map(|item| {
                let mut field = board::Field::decode(item.value.as_slice()).unwrap();
                field.id = None;
                let text = field.text.as_mut().unwrap();
                text.id = None;
                text.parent = None;
                field
            })
            .collect::<Vec<_>>()
    };
    for capture in [
        &include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/c_0603_loaded_front_0.ipc.bin"
        )[..],
        &include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/c_0603_loaded_front_180.ipc.bin"
        )[..],
    ] {
        let kicad = board::FootprintInstance::decode(capture).unwrap();
        let position = kicad.position.unwrap();
        let x = copperpour_ipc::builders::nm_to_mm(position.x_nm);
        let y = copperpour_ipc::builders::nm_to_mm(position.y_nm);
        let rotation = kicad.orientation.unwrap().value_degrees;
        let expected = custom_fields(kicad.definition.as_ref().unwrap());
        assert_eq!(
            expected
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["KiLib_Generator"],
            "the capture holds the library's one custom property"
        );
        let prepared = PreparedFootprintPlacement::from_library(
            C_0603,
            "Capacitor_SMD:C_0603_1608Metric",
            "C1",
            None,
            x,
            y,
            rotation,
            "F.Cu",
            Some(tmp.path()),
        )
        .unwrap();
        let item = prepared
            .ipc_item(
                "Capacitor_SMD:C_0603_1608Metric",
                "C1",
                x,
                y,
                crate::tools::library_footprint::CarriedByKiCad::ALL,
            )
            .unwrap();
        let built = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
        assert_eq!(
            custom_fields(built.definition.as_ref().unwrap()),
            expected,
            "custom properties at {rotation}°"
        );
    }
}

/// A library Datasheet reaches the IPC item, on the instance and its
/// definition, as the sync gives it to the footprints it adds. Read from
/// the installed library (CC BY-SA), whose
/// `Package_SO:Texas_S-PDSO-G8_3x3mm_P0.65mm` has a Datasheet URL; skips
/// without one.
#[test]
fn the_ipc_item_carries_the_librarys_datasheet() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    const NAME: &str = "Texas_S-PDSO-G8_3x3mm_P0.65mm";
    let Some(pretty) = crate::tools::find_kicad_library_dirs("footprints")
        .into_iter()
        .map(|dir| dir.join("Package_SO.pretty"))
        .find(|pretty| pretty.join(format!("{NAME}.kicad_mod")).is_file())
    else {
        eprintln!("SKIP: no installed Package_SO.pretty/{NAME}.kicad_mod");
        return;
    };
    let source = std::fs::read_to_string(pretty.join(format!("{NAME}.kicad_mod"))).unwrap();
    let Some(url) = source
        .split("(property \"Datasheet\" \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .filter(|url| !url.is_empty())
        .map(str::to_string)
    else {
        eprintln!("SKIP: the installed {NAME} has no Datasheet");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    library_fixture(tmp.path(), "Package_SO", &pretty);
    let lib_id = format!("Package_SO:{NAME}");
    let prepared = PreparedFootprintPlacement::from_library(
        &source,
        &lib_id,
        "U1",
        None,
        10.0,
        20.0,
        0.0,
        "F.Cu",
        Some(tmp.path()),
    )
    .unwrap();
    let item = prepared
        .ipc_item(
            &lib_id,
            "U1",
            10.0,
            20.0,
            crate::tools::library_footprint::CarriedByKiCad::ALL,
        )
        .unwrap();
    let built = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
    let shown = |field: &Option<board::Field>| {
        field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .map(|text| text.text.clone())
    };
    assert_eq!(shown(&built.datasheet_field), Some(url));
    assert_eq!(
        built.definition.as_ref().unwrap().datasheet_field,
        built.datasheet_field
    );
    assert_eq!(shown(&built.reference_field).as_deref(), Some("U1"));
}

/// Custom pads reach the IPC item as KiCad 10.0.8 holds them after
/// placing the same stock footprints itself (`custom_pads_ipc.README.md`):
/// shape, anchor, size, position, angle and every primitive, pad-local and
/// unrotated, at 0° and 90° and for both anchor shapes (#679). Only what
/// KiCad assigns itself (each primitive's id, parent and empty net) is
/// left out of the comparison.
#[test]
fn the_ipc_item_carries_custom_pads_as_kicad_places_them() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    const VQFN: &str = "VQFN-20-1EP_3x3mm_P0.45mm_EP1.55x1.55mm";
    const VQFN_SOURCE: &str = include_str!(
        "../../../../../copperpour-core/tests/fixtures/pad_primitives_vqfn20_kicad10.kicad_mod"
    );
    let pads = |footprint: &board::FootprintInstance| {
        footprint
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.Pad"))
            .map(|item| board::Pad::decode(item.value.as_slice()).unwrap())
            .collect::<Vec<_>>()
    };
    let comparable = |shapes: &[board::BoardGraphicShape]| {
        shapes
            .iter()
            .cloned()
            .map(|mut shape| {
                shape.id = None;
                shape.parent = None;
                shape.net = None;
                shape
            })
            .collect::<Vec<_>>()
    };
    let mut custom = 0;
    for (capture, library, name, source) in [
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_vqfn20_0_ipc.bin"
            )[..],
            "Package_DFN_QFN",
            VQFN,
            VQFN_SOURCE,
        ),
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_vqfn20_90_ipc.bin"
            )[..],
            "Package_DFN_QFN",
            VQFN,
            VQFN_SOURCE,
        ),
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_microsd_ipc.bin"
            )[..],
            "Connector_Card",
            "SD-SIM_microSD-microSIM_Molex_104168-1620",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/pad_primitives_microsd_kicad10.kicad_mod"
            ),
        ),
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_wuerth_ipc.bin"
            )[..],
            "Mounting_Wuerth",
            "Mounting_Wuerth_WA-SMSE-ExternalM3_H10mm_9771100360",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/pad_primitives_wuerth_kicad10.kicad_mod"
            ),
        ),
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_fiducial_ipc.bin"
            )[..],
            "Fiducial",
            "Fiducial_Cross_1.5mm_Mask2mm",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/pad_primitives_fiducial_kicad10.kicad_mod"
            ),
        ),
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_0_ipc.bin"
            )[..],
            "OptoDevice",
            "Osram_SFH2201",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_kicad10.kicad_mod"
            ),
        ),
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_270_ipc.bin"
            )[..],
            "OptoDevice",
            "Osram_SFH2201",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_kicad10.kicad_mod"
            ),
        ),
    ] {
        let kicad = board::FootprintInstance::decode(capture).unwrap();
        let reference = kicad
            .reference_field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .map(|text| text.text.clone())
            .unwrap();
        let position = kicad.position.unwrap();
        let x = copperpour_ipc::builders::nm_to_mm(position.x_nm);
        let y = copperpour_ipc::builders::nm_to_mm(position.y_nm);
        let rotation = kicad.orientation.unwrap().value_degrees;
        let tmp = tempfile::tempdir().unwrap();
        let pretty = tmp.path().join(format!("{library}.pretty"));
        std::fs::create_dir(&pretty).unwrap();
        std::fs::write(pretty.join(format!("{name}.kicad_mod")), source).unwrap();
        library_fixture(tmp.path(), library, &pretty);
        let lib_id = format!("{library}:{name}");
        let prepared = PreparedFootprintPlacement::from_library(
            source,
            &lib_id,
            &reference,
            None,
            x,
            y,
            rotation,
            "F.Cu",
            Some(tmp.path()),
        )
        .unwrap();
        let item = prepared
            .ipc_item(
                &lib_id,
                &reference,
                x,
                y,
                crate::tools::library_footprint::CarriedByKiCad::ALL,
            )
            .unwrap();
        let built = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
        let (kicad_pads, built_pads) = (pads(&kicad), pads(&built));
        assert_eq!(kicad_pads.len(), built_pads.len(), "{reference}");
        for (kicad_pad, built_pad) in kicad_pads.iter().zip(&built_pads) {
            let kicad_stack = kicad_pad.pad_stack.as_ref().unwrap();
            let kicad_layer = &kicad_stack.copper_layers[0];
            if kicad_layer.shape != board::PadStackShape::PssCustom as i32 {
                continue;
            }
            custom += 1;
            let pad = format!("{reference} pad '{}'", kicad_pad.number);
            let built_stack = built_pad.pad_stack.as_ref().unwrap();
            let built_layer = &built_stack.copper_layers[0];
            assert_eq!(built_pad.number, kicad_pad.number, "{pad}");
            assert_eq!(built_pad.position, kicad_pad.position, "{pad}");
            // The same angle, within one turn: the builder sends -90° where
            // KiCad reports 270°.
            let turn = |stack: &board::PadStack| {
                stack
                    .angle
                    .as_ref()
                    .map(|angle| angle.value_degrees.rem_euclid(360.0))
            };
            assert_eq!(turn(built_stack), turn(kicad_stack), "{pad}");
            assert_eq!(built_layer.shape, kicad_layer.shape, "{pad}");
            assert_eq!(
                built_layer.custom_anchor_shape, kicad_layer.custom_anchor_shape,
                "{pad}"
            );
            assert_eq!(built_layer.size, kicad_layer.size, "{pad}");
            // The zone connection and spoke angle KiCad holds after its
            // parser loaded the pad: 90° for a rect anchor, 45° for a
            // circle one.
            assert_eq!(
                built_stack.zone_settings, kicad_stack.zone_settings,
                "{pad}"
            );
            assert_eq!(
                comparable(&built_layer.custom_shapes),
                comparable(&kicad_layer.custom_shapes),
                "{pad}"
            );
        }
    }
    assert_eq!(
        custom,
        8 + 8 + 2 + 3 + 1 + 2 + 2,
        "every captured custom pad"
    );
}

/// Placement sends the custom pads of KiCad 6's stock VQFN-20 with the 90°
/// spoke angle KiCad gives them on load (`custom_pads_vqfn20_kicad6.README.md`).
#[test]
fn a_kicad_6_custom_pad_is_placed_with_its_file_versions_spoke_angle() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    let prepared = PreparedFootprintPlacement::from_library(
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/custom_pads_vqfn20_kicad6.kicad_mod"
        ),
        "Package_DFN_QFN:VQFN-20-1EP_3x3mm_P0.45mm_EP1.55x1.55mm",
        "U1",
        None,
        100.0,
        100.0,
        0.0,
        "F.Cu",
        None,
    )
    .unwrap();
    let item = prepared
        .ipc_item(
            "Package_DFN_QFN:VQFN-20-1EP_3x3mm_P0.45mm_EP1.55x1.55mm",
            "U1",
            100.0,
            100.0,
            crate::tools::library_footprint::CarriedByKiCad::ALL,
        )
        .unwrap();
    let built = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
    let angles = built
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.Pad"))
        .map(|item| board::Pad::decode(item.value.as_slice()).unwrap())
        .filter_map(|pad| {
            let stack = pad.pad_stack.unwrap();
            (stack.copper_layers[0].shape == board::PadStackShape::PssCustom as i32).then(|| {
                let spokes = stack.zone_settings.unwrap().thermal_spokes.unwrap();
                spokes.angle.unwrap().value_degrees
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(angles, [90.0; 8]);
}

/// Pad solder margins reach the IPC item as KiCad 10.0.8 holds them after
/// placing the same stock footprints itself: the PQFN-8's paste margin on
/// four of its pads (`issue_300_ipc.README.md`) and the fiducial's mask
/// margin (`custom_pads_ipc.README.md`), on both outer layers, and nothing
/// on the pads without one. Neither footprint has margins of its own.
#[test]
fn the_ipc_item_carries_pad_solder_margins_as_kicad_places_them() {
    use copperpour_ipc::proto::kiapi::board::types as board;
    let margins = |outer: Option<&board::PadStackOuterLayer>| {
        let mask = outer.and_then(|outer| outer.solder_mask_settings.as_ref());
        let paste = outer.and_then(|outer| outer.solder_paste_settings.as_ref());
        (
            mask.and_then(|mask| mask.solder_mask_margin),
            paste.and_then(|paste| paste.solder_paste_margin),
            paste.and_then(|paste| paste.solder_paste_margin_ratio),
        )
    };
    let summary = |footprint: &board::FootprintInstance| {
        let overrides = footprint.overrides.unwrap_or_default();
        let pads = footprint
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.Pad"))
            .map(|item| {
                let pad = board::Pad::decode(item.value.as_slice()).unwrap();
                let stack = pad.pad_stack.unwrap();
                (
                    pad.number,
                    margins(stack.front_outer_layers.as_ref()),
                    margins(stack.back_outer_layers.as_ref()),
                )
            })
            .collect::<Vec<_>>();
        (
            overrides
                .solder_mask
                .and_then(|mask| mask.solder_mask_margin),
            overrides.solder_paste,
            pads,
        )
    };
    let mut with_margins = 0;
    for (capture, library, name, source) in [
        (
            &include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_300_u6.ipc.bin")[..],
            "Package_DFN_QFN",
            "PQFN-8-EP_6x5mm_P1.27mm_Generic",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/issue_300_pqfn8_kicad10.kicad_mod"
            ),
        ),
        (
            &include_bytes!(
                "../../../../../copperpour-core/tests/fixtures/custom_pads_fiducial_ipc.bin"
            )[..],
            "Fiducial",
            "Fiducial_Cross_1.5mm_Mask2mm",
            include_str!(
                "../../../../../copperpour-core/tests/fixtures/pad_primitives_fiducial_kicad10.kicad_mod"
            ),
        ),
    ] {
        let kicad = board::FootprintInstance::decode(capture).unwrap();
        let reference = kicad
            .reference_field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .map(|text| text.text.clone())
            .unwrap();
        let position = kicad.position.unwrap();
        let x = copperpour_ipc::builders::nm_to_mm(position.x_nm);
        let y = copperpour_ipc::builders::nm_to_mm(position.y_nm);
        let rotation = kicad.orientation.unwrap().value_degrees;
        let tmp = tempfile::tempdir().unwrap();
        let pretty = tmp.path().join(format!("{library}.pretty"));
        std::fs::create_dir(&pretty).unwrap();
        std::fs::write(pretty.join(format!("{name}.kicad_mod")), source).unwrap();
        library_fixture(tmp.path(), library, &pretty);
        let lib_id = format!("{library}:{name}");
        let prepared = PreparedFootprintPlacement::from_library(
            source,
            &lib_id,
            &reference,
            None,
            x,
            y,
            rotation,
            "F.Cu",
            Some(tmp.path()),
        )
        .unwrap();
        let item = prepared
            .ipc_item(
                &lib_id,
                &reference,
                x,
                y,
                crate::tools::library_footprint::CarriedByKiCad::ALL,
            )
            .unwrap();
        let built = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
        let kicad = summary(&kicad);
        assert_eq!(summary(&built), kicad, "{reference}");
        with_margins += kicad
            .2
            .iter()
            .filter(|(_, front, _)| *front != (None, None, None))
            .count();
    }
    assert_eq!(with_margins, 4 + 1, "every captured pad with a margin");
}

/// A custom pad with `(clearance convexhull)` is refused by name: KiCad's
/// pad message has no field for it, and placing it with the outline
/// clearance would give the board a different zone clearance from the
/// library (#679).
#[test]
fn a_convexhull_custom_pad_is_refused_with_the_pad_named() {
    let source = include_str!(
        "../../../../../copperpour-core/tests/fixtures/pad_primitives_vqfn20_kicad10.kicad_mod"
    )
    .replace("(clearance outline)", "(clearance convexhull)");
    let error = extract_pad_definitions(&source).unwrap_err().to_string();
    assert!(
        error.contains("custom pad '1'") && error.contains("convexhull"),
        "{error}"
    );
}

/// The issue's reproduction, served: a stock C_0603 placed live at 180°
/// reaches KiCad with the library's Reference on F.SilkS and its Value
/// visible on F.Fab, both with a 0.15 mm stroke and kept upright, and the
/// response carries no warning (#157).
#[tokio::test]
async fn place_component_sends_the_librarys_reference_and_value() {
    use crate::tools::pcb_board::board_mock::{
        ItemStore, ctx_talking_to, spawn_kicad_holding_items,
    };
    use copperpour_ipc::proto::kiapi::board::types as board;
    use std::sync::{Arc, Mutex};

    let tmp = tempfile::tempdir().unwrap();
    let board_path = capacitor_fixture(tmp.path(), C_0603);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(&board_path, vec![], store.clone(), |_| {}, |_, _| None);
    let args = json!({
        "board": board_path.to_string_lossy(),
        "footprint": "Capacitor_SMD:C_0603_1608Metric",
        "reference": "C11",
        "x": 20.0, "y": 30.0, "rotation": 180.0,
    });
    let res = handle_place_component(&args, &ctx_talking_to(server.address().to_string()))
        .await
        .unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["source"], "ipc");
    assert!(out.get("warning").is_none(), "{out}");

    let placed =
        board::FootprintInstance::decode(store.lock().unwrap().items[0].value.as_slice()).unwrap();
    for (field, text, layer) in [
        (&placed.reference_field, "C11", board::BoardLayer::BlFSilkS),
        (
            &placed.value_field,
            "C_0603_1608Metric",
            board::BoardLayer::BlFFab,
        ),
    ] {
        let field = field.as_ref().unwrap();
        assert!(field.visible, "{} is visible in the library", field.name);
        let board_text = field.text.as_ref().unwrap();
        assert_eq!(board_text.layer, layer as i32, "{}", field.name);
        let shown = board_text.text.as_ref().unwrap();
        assert_eq!(shown.text, text);
        let attributes = shown.attributes.as_ref().unwrap();
        assert_eq!(attributes.stroke_width.unwrap().value_nm, 150_000);
        assert_eq!(attributes.line_spacing, 1.0);
        assert!(attributes.keep_upright, "{} keeps upright", field.name);
    }
}

#[tokio::test]
async fn served_placement_reports_uncertainty_for_a_missing_live_angle() {
    use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
    use copperpour_ipc::{builders, proto::kiapi};
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let board = capacitor_fixture(dir.path(), C_0603);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |_| {},
        |command, held| {
            if !command.type_url.ends_with("GetItems") || held.creates == 0 {
                return None;
            }
            let mut footprint =
                kiapi::board::types::FootprintInstance::decode(held.items[0].value.as_slice())
                    .unwrap();
            footprint.orientation = None;
            Some(builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![builders::pack_any(
                        &footprint,
                        "kiapi.board.types.FootprintInstance",
                    )],
                    ..Default::default()
                },
                "kiapi.common.commands.GetItemsResponse",
            ))
        },
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "place_component", "arguments": {
                "board": board, "footprint": "Capacitor_SMD:C_0603_1608Metric",
                "reference": "C11", "x": 20.0, "y": 30.0
            }}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let body: serde_json::Value =
        serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("C11") && reason.contains("no readable orientation"),
        "{body}"
    );
    let held = store.lock().unwrap();
    assert_eq!((held.creates, held.updates, held.deletes), (1, 0, 0));
}

/// KiCad 10's stock M.2 edge connectors write Reference and Value twice
/// each, and which copy KiCad keeps is not to be guessed. Such a part is
/// placed with the fields every footprint gets, and the response says so,
/// rather than the part being refused over its text (#157). Read from the
/// installed library, which is CC BY-SA; skips without one.
#[tokio::test]
async fn place_component_says_when_the_librarys_fields_cannot_be_read() {
    use crate::tools::pcb_board::board_mock::{
        ItemStore, ctx_talking_to, spawn_kicad_holding_items,
    };
    use copperpour_ipc::proto::kiapi::board::types as board;
    use std::sync::{Arc, Mutex};

    let Some(pretty) = crate::tools::find_kicad_library_dirs("footprints")
        .into_iter()
        .map(|dir| dir.join("Connector_PCBEdge.pretty"))
        .find(|pretty| pretty.join("M.2_2230-xx-E.kicad_mod").is_file())
    else {
        eprintln!("SKIP: no installed Connector_PCBEdge.pretty/M.2_2230-xx-E.kicad_mod");
        return;
    };
    let source = std::fs::read_to_string(pretty.join("M.2_2230-xx-E.kicad_mod")).unwrap();
    if source.matches("(property \"Reference\"").count() < 2 {
        eprintln!("SKIP: the installed M.2_2230-xx-E writes Reference once");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let board_path = library_fixture(tmp.path(), "Connector_PCBEdge", &pretty);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(&board_path, vec![], store.clone(), |_| {}, |_, _| None);
    let args = json!({
        "board": board_path.to_string_lossy(),
        "footprint": "Connector_PCBEdge:M.2_2230-xx-E",
        "reference": "J1",
        "x": 20.0, "y": 30.0,
    });
    let res = handle_place_component(&args, &ctx_talking_to(server.address().to_string()))
        .await
        .unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["source"], "ipc");
    let warning = out["warning"].as_str().expect("a warning");
    assert!(
        warning.starts_with("Connector_PCBEdge:M.2_2230-xx-E's library properties could not be read, so J1 was placed with default Reference and Value fields"),
        "{warning}"
    );
    assert!(warning.contains("appears more than once"), "{warning}");

    let placed =
        board::FootprintInstance::decode(store.lock().unwrap().items[0].value.as_slice()).unwrap();
    let value = placed.value_field.unwrap();
    assert!(!value.visible, "the default Value is hidden");
    assert_eq!(
        value.text.unwrap().layer,
        board::BoardLayer::BlFSilkS as i32,
        "the default Value is on the silkscreen"
    );
}

#[tokio::test]
async fn place_component_mirrors_a_back_side_part_into_a_closed_board() {
    let tmp = tempfile::tempdir().unwrap();
    let board = capacitor_fixture(tmp.path(), C_0603);

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Capacitor_SMD:C_0603_1608Metric",
        "reference": "C1",
        "x": 50.0, "y": 60.0, "rotation": 90.0,
        "layer": "B.Cu",
    });
    let res = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["source"], "file");
    assert_eq!(out["layer"], "B.Cu");

    let written = std::fs::read_to_string(&board).unwrap();
    let block = &written[written.find("(footprint \"").unwrap()..];
    assert!(
        block.contains("(at 50 60 90)"),
        "placement missing:\n{block}"
    );
    assert!(
        block.contains("(layers \"B.Cu\" \"B.Mask\" \"B.Paste\")"),
        "pads must be on the back:\n{block}"
    );
    assert!(
        !block.contains("\"F.Cu\""),
        "nothing may stay on the front:\n{block}"
    );
    assert!(
        block.contains("(model \""),
        "the model must be carried:\n{block}"
    );
    assert_eq!(count_parens(&written), 0, "board is no longer balanced");
}

/// The layer list and own solder-mask margin of each graphic in the first
/// footprint of `board` whose copper has its solder mask open, sorted.
fn masked_graphics(board: &str) -> Vec<(Vec<String>, Option<String>)> {
    let root = copperpour_sexp::parse_sexp(board).unwrap();
    let footprint = root.find_all("footprint").into_iter().next().unwrap();
    let mut out: Vec<_> = footprint
        .children()
        .unwrap()
        .iter()
        .filter(|graphic| graphic.head().is_some_and(|head| head.starts_with("fp_")))
        .filter_map(|graphic| {
            let layers: Vec<String> = graphic.find("layers")?.children().unwrap()[1..]
                .iter()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect();
            let margin = graphic
                .find_f64("solder_mask_margin")
                .map(|margin| format!("{margin}"));
            Some((layers, margin))
        })
        .collect();
    out.sort();
    out
}

/// #1187: masked copper placed into a closed board keeps its openings and
/// margins; on B.Cu each one moves to the other side with its mask, as in
/// KiCad's own flip of the same footprint (`masked_copper_flip_back.kicad_pcb`).
#[tokio::test]
async fn place_component_carries_masked_copper_into_a_closed_board_on_either_side() {
    const LIBRARY: &str =
        include_str!("../../../../../copperpour-core/tests/fixtures/masked_copper_tp1.kicad_mod");
    const KICAD_BACK: &str = include_str!(
        "../../../../../copperpour-core/tests/fixtures/masked_copper_flip_back.kicad_pcb"
    );
    let owned = |pairs: &[(&[&str], Option<&str>)]| -> Vec<(Vec<String>, Option<String>)> {
        let mut out: Vec<_> = pairs
            .iter()
            .map(|(layers, margin)| {
                (
                    layers.iter().map(|layer| layer.to_string()).collect(),
                    margin.map(str::to_string),
                )
            })
            .collect();
        out.sort();
        out
    };
    let front = owned(&[
        (&["B.Cu", "B.Mask"], None),
        (&["B.Cu", "B.Mask"], Some("0.05")),
        (&["F.Cu", "F.Mask"], None),
        (&["F.Cu", "F.Mask"], Some("0.02")),
    ]);
    let back = owned(&[
        (&["B.Cu", "B.Mask"], None),
        (&["B.Cu", "B.Mask"], Some("0.02")),
        (&["F.Cu", "F.Mask"], None),
        (&["F.Cu", "F.Mask"], Some("0.05")),
    ]);
    assert_eq!(masked_graphics(KICAD_BACK), back, "KiCad's own flip");

    for (layer, expected) in [("F.Cu", &front), ("B.Cu", &back)] {
        let tmp = tempfile::tempdir().unwrap();
        let pretty = tmp.path().join("MultiLayer.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        std::fs::write(pretty.join("TP_MaskedCopper.kicad_mod"), LIBRARY).unwrap();
        let board = library_fixture(tmp.path(), "MultiLayer", &pretty);

        let args = json!({
            "board": board.to_string_lossy(),
            "footprint": "MultiLayer:TP_MaskedCopper",
            "reference": "TP1",
            "x": 50.0, "y": 60.0,
            "layer": layer,
        });
        let res = handle_place_component(&args, &test_ctx()).await.unwrap();
        assert!(!res.is_error, "{layer}: {:?}", res.content);
        let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
        assert_eq!(out["source"], "file");
        assert_eq!(out["layer"], layer);

        let written = std::fs::read_to_string(&board).unwrap();
        assert_eq!(&masked_graphics(&written), expected, "{layer}:\n{written}");
        assert_eq!(count_parens(&written), 0, "board is no longer balanced");
    }
}

/// A library graphic that repeats its `layer`, `layers` or
/// `solder_mask_margin` clause is refused, and the closed board is left as it
/// was: KiCad's parser applies each clause in turn, so the last one wins
/// (`PCB_IO_KICAD_SEXPR_PARSER::parsePCB_SHAPE`), where the placement would
/// read the first. KiCad never writes a repeat; each case is KiCad's TP1 with
/// one clause added by hand.
#[tokio::test]
async fn place_component_refuses_a_graphic_that_repeats_a_layer_or_margin_clause() {
    const LIBRARY: &str =
        include_str!("../../../../../copperpour-core/tests/fixtures/masked_copper_tp1.kicad_mod");
    for (case, anchor, edited, reason) in [
        (
            "layers",
            "(solder_mask_margin 0.02)",
            r#"(solder_mask_margin 0.02) (layers "B.Cu" "B.Mask")"#,
            "graphic repeats its layers clause",
        ),
        (
            "layer",
            r#"(uuid "bff799f1"#,
            r#"(layer "B.Cu") (uuid "bff799f1"#,
            "graphic repeats its layer clause",
        ),
        (
            "solder_mask_margin",
            "(solder_mask_margin 0.02)",
            "(solder_mask_margin 0.02) (solder_mask_margin 0.03)",
            "graphic repeats its solder_mask_margin clause",
        ),
    ] {
        assert_eq!(LIBRARY.matches(anchor).count(), 1, "{case}");
        let library = LIBRARY.replacen(anchor, edited, 1);
        let tmp = tempfile::tempdir().unwrap();
        let pretty = tmp.path().join("MultiLayer.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        std::fs::write(pretty.join("TP_MaskedCopper.kicad_mod"), &library).unwrap();
        let board = library_fixture(tmp.path(), "MultiLayer", &pretty);
        let before = std::fs::read_to_string(&board).unwrap();

        let args = json!({
            "board": board.to_string_lossy(),
            "footprint": "MultiLayer:TP_MaskedCopper",
            "reference": "TP1",
            "x": 50.0, "y": 60.0,
            "layer": "F.Cu",
        });
        let res = handle_place_component(&args, &test_ctx()).await.unwrap();
        assert!(res.is_error, "{case}: {:?}", res.content);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&res).as_deref(),
            Some("malformed_file"),
            "{case}"
        );
        let text = result_text(&res);
        assert!(text.contains(reason), "{case}: {text}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before, "{case}");
    }
}

#[tokio::test]
async fn a_back_side_mirror_the_closed_board_cannot_make_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    // offset.y is negated by a real flip; the closed-board mirror does not
    // reproduce KiCad's model transform, so it must refuse, not guess.
    let source = C_0603.replacen("(xyz 0 0 0)", "(xyz 0 0.2 0)", 1);
    let board = capacitor_fixture(tmp.path(), &source);

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Capacitor_SMD:C_0603_1608Metric",
        "reference": "C1",
        "x": 50.0, "y": 60.0,
        "layer": "B.Cu",
    });
    let res = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(res.is_error, "the mirror must be refused");
    let text = result_text(&res);
    assert!(text.contains("not modified"), "{text}");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), EMPTY_BOARD);
}

#[tokio::test]
async fn place_component_refuses_a_side_that_is_not_f_cu_or_b_cu() {
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    let before = std::fs::read_to_string(&board).unwrap();

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1",
        "x": 10.0, "y": 20.0,
        "layer": "In1.Cu",
    });
    let res = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&res).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

#[tokio::test]
async fn place_component_reaches_b_cu_through_kicads_native_flip() {
    use crate::tools::pcb_board::board_mock::{
        ItemStore, ctx_talking_to, spawn_kicad_holding_items,
    };
    use std::sync::{Arc, Mutex};

    let tmp = tempfile::tempdir().unwrap();
    // A model a flip would have to move: the closed-board mirror refuses
    // it, and the live path must not care, because KiCad flips natively.
    let source = C_0603.replacen("(xyz 0 0 0)", "(xyz 0 0.2 0)", 1);
    let board = capacitor_fixture(tmp.path(), &source);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let flips = Arc::new(Mutex::new(0usize));
    let flips_in_mock = flips.clone();
    // KiCad's FOOTPRINT::Flip about its own anchor, reduced to what the
    // read-back checks: the side and the negated orientation.
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |_| {},
        move |command, held| {
            if !command.type_url.ends_with("kiapi.board.commands.FlipItems") {
                return None;
            }
            *flips_in_mock.lock().unwrap() += 1;
            Some(flip_mock_footprints(command, held))
        },
    );

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Capacitor_SMD:C_0603_1608Metric",
        "reference": "C1",
        "x": 50.0, "y": 60.0, "rotation": 90.0,
        "layer": "B.Cu",
    });
    let res = handle_place_component(&args, &ctx_talking_to(server.address().to_string()))
        .await
        .unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["source"], "ipc");
    assert_eq!(out["layer"], "B.Cu");
    assert_eq!(out["rotation"], 90.0);
    assert_eq!(out["models"].as_array().map(Vec::len), Some(1));
    assert_eq!(*flips.lock().unwrap(), 1, "exactly one native flip");
    assert_eq!(store.lock().unwrap().creates, 1);
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        EMPTY_BOARD,
        "a live placement must never touch the board file"
    );
}

fn flip_mock_footprints(
    command: &prost_types::Any,
    held: &mut crate::tools::pcb_board::board_mock::ItemStore,
) -> prost_types::Any {
    use crate::tools::pcb_board::board_mock::item_kiid;
    use copperpour_ipc::{builders::pack_any, proto::kiapi};

    let request = kiapi::board::commands::FlipItems::decode(command.value.as_slice()).unwrap();
    let mut flipped_items = Vec::new();
    for id in request.items {
        let slot = held
            .items
            .iter_mut()
            .find(|item| item_kiid(item).as_deref() == Some(id.value.as_str()))
            .unwrap();
        let mut fp = kiapi::board::types::FootprintInstance::decode(slot.value.as_slice()).unwrap();
        fp.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
        fp.orientation = Some(kiapi::common::types::Angle {
            value_degrees: -fp.orientation.unwrap_or_default().value_degrees,
        });
        *slot = pack_any(&fp, "kiapi.board.types.FootprintInstance");
        flipped_items.push(kiapi::board::commands::ItemFlipResult {
            status: Some(kiapi::common::commands::ItemStatus {
                code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                error_message: String::new(),
            }),
            item: Some(slot.clone()),
        });
    }
    pack_any(
        &kiapi::board::commands::FlipItemsResponse {
            header: None,
            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
            flipped_items,
        },
        "kiapi.board.commands.FlipItemsResponse",
    )
}

#[tokio::test]
async fn served_back_side_custom_padstack_reads_layers_before_writing() {
    use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
    use copperpour_ipc::{builders::pack_any, proto::kiapi};
    use kiapi::board::types::{BoardLayer, FootprintInstance, Pad, PadStackType};
    use std::sync::{Arc, Mutex};

    const ENTRY: &str = "PinHeader_1x03_P2.54mm_Vertical";
    let copper = [
        BoardLayer::BlFCu,
        BoardLayer::BlIn1Cu,
        BoardLayer::BlIn2Cu,
        BoardLayer::BlBCu,
    ];
    let dir = tempfile::tempdir().unwrap();
    let pretty = dir.path().join("PadStacks.pretty");
    std::fs::create_dir(&pretty).unwrap();
    std::fs::write(
        pretty.join(format!("{ENTRY}.kicad_mod")),
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/padstacks_custom_kicad10.kicad_mod"
        ),
    )
    .unwrap();
    let board = library_fixture(dir.path(), "PadStacks", &pretty);

    for layer_query_succeeds in [true, false] {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let observed = sent.clone();
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            |_| {},
            move |command, held| {
                let name = command.type_url.rsplit('.').next().unwrap();
                if matches!(
                    name,
                    "GetBoardEnabledLayers" | "BeginCommit" | "CreateItems"
                ) {
                    observed.lock().unwrap().push(name.to_string());
                }
                match name {
                    "GetBoardEnabledLayers" if layer_query_succeeds => Some(pack_any(
                        &kiapi::board::commands::BoardEnabledLayersResponse {
                            layers: copper.map(|layer| layer as i32).to_vec(),
                            copper_layer_count: 4,
                        },
                        "kiapi.board.commands.BoardEnabledLayersResponse",
                    )),
                    "FlipItems" => Some(flip_mock_footprints(command, held)),
                    _ => None,
                }
            },
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let reply = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "place_component", "arguments": {
                    "board": board, "footprint": format!("PadStacks:{ENTRY}"),
                    "reference": "J1", "x": 20.0, "y": 30.0, "layer": "B.Cu"
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        let sent = sent.lock().unwrap();
        if layer_query_succeeds {
            assert_ne!(reply["isError"], true, "{body}");
            assert_eq!(body["layer"], "B.Cu", "{body}");
            assert_eq!(
                &*sent,
                &["GetBoardEnabledLayers", "CreateItems", "BeginCommit"],
                "read the layers before creating the footprint"
            );
            // The mock flip only changes the pose, so these are the pads from CreateItems.
            let held = store.lock().unwrap();
            let footprint = FootprintInstance::decode(held.items[0].value.as_slice()).unwrap();
            let stack = footprint
                .definition
                .unwrap()
                .items
                .iter()
                .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
                .map(|item| Pad::decode(item.value.as_slice()).unwrap())
                .find(|pad| pad.number == "1")
                .unwrap()
                .pad_stack
                .unwrap();
            assert_eq!(stack.r#type, PadStackType::PstCustom as i32);
            assert_eq!(
                stack
                    .copper_layers
                    .iter()
                    .map(|layer| layer.layer())
                    .collect::<Vec<_>>(),
                copper
            );
            assert!(reporter.captured().is_empty());
        } else {
            assert_eq!(reply["isError"], true, "{body}");
            assert_eq!(body["error"]["kind"], "handler_error", "{body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("no enabled-layer set"),
                "{body}"
            );
            assert_eq!(*sent, ["GetBoardEnabledLayers"]);
            assert_eq!(reporter.captured().len(), 1);
        }
        assert_eq!(std::fs::read_to_string(&board).unwrap(), EMPTY_BOARD);
    }
}

#[test]
fn a_pre_6_0_module_footprint_is_recognised() {
    // easyeda2kicad output, verbatim apart from its model path.
    let legacy = "(module easyeda2kicad:C0603 (layer F.Cu) (tedit 5DC5F6A4)\n\
                  \t(attr smd)\n\
                  \t(fp_text reference REF** (at 0.000 -4.000) (layer F.SilkS)\n\
                  \t\t(effects (font (size 1 1) (thickness 0.15)))\n\
                  \t)\n\
                  \t(pad 1 smd rect (at -0.70 0.00 0.00) (size 0.800 0.900) (layers F.Cu F.Paste F.Mask))\n\
                  )";
    assert!(is_legacy_module_footprint(legacy));
    assert!(!is_legacy_module_footprint(&library_footprint()));
    assert!(!is_legacy_module_footprint("not a footprint"));
}

/// KiCad 11's `fp upgrade` nests the footprint in a `(kicad_footprint_lib …)`.
/// The board file gets the footprint alone, without the file's version, by
/// which KiCad would read the rest of the board (#1760).
#[tokio::test]
async fn a_legacy_footprint_upgraded_by_kicad_11_is_placed() {
    let tmp = tempfile::tempdir().unwrap();
    let upgraded = tmp.path().join("upgraded.kicad_mod");
    std::fs::write(
        &upgraded,
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/footprint_lib_root_kicad11.kicad_mod"
        ),
    )
    .unwrap();
    let fixture = upgraded.display();
    let board = fallback_fixture(tmp.path());
    std::fs::write(
        tmp.path()
            .join("Resistor_SMD.pretty/R_0805_2012Metric.kicad_mod"),
        "(module R_0805_2012Metric (layer F.Cu) (tedit 5DC5F6A4))",
    )
    .unwrap();
    let mut ctx = test_ctx();
    ctx.config.kicad_cli = crate::tools::cli::test_support::write_script(
        tmp.path(),
        "kicad-cli",
        &format!("#!/bin/sh\nmkdir \"$4\" && cp '{fixture}' \"$4/R.kicad_mod\"\n"),
        &format!("@mkdir \"%~4\" && copy /y \"{fixture}\" \"%~4\\R.kicad_mod\" >nul\r\n"),
    )
    .display()
    .to_string();

    let placed = handle_place_component(
        &json!({
            "board": board, "footprint": "Resistor_SMD:R_0805_2012Metric",
            "reference": "R7", "x": 50.0, "y": 60.0,
        }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!placed.is_error, "{:?}", placed.content);
    let written = copperpour_sexp::parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let footprint = written.find("footprint").unwrap();
    assert_eq!(
        footprint.get(1).unwrap().as_str(),
        Some("Resistor_SMD:R_0805_2012Metric")
    );
    assert_eq!(footprint.find_all("pad").len(), 2);
    assert!(footprint.find("version").is_none());
}

/// Live: needs `kicad-cli` on PATH. Run with
/// `cargo test -p copperpour-tools-pcb -- --ignored legacy_footprint_is_upgraded_by_kicad_cli`.
#[tokio::test]
#[ignore = "needs kicad-cli on PATH"]
async fn legacy_footprint_is_upgraded_by_kicad_cli() {
    let legacy = "(module easyeda2kicad:C0603 (layer F.Cu) (tedit 5DC5F6A4)\n\
                  \t(attr smd)\n\
                  \t(fp_text reference REF** (at 0.000 -4.000) (layer F.SilkS)\n\
                  \t\t(effects (font (size 1 1) (thickness 0.15)))\n\
                  \t)\n\
                  \t(fp_text value C0603 (at 0.000 4.000) (layer F.Fab)\n\
                  \t\t(effects (font (size 1 1) (thickness 0.15)))\n\
                  \t)\n\
                  \t(pad 1 smd rect (at -0.70 0.00 0.00) (size 0.800 0.900) (layers F.Cu F.Paste F.Mask))\n\
                  \t(fp_arc (start 1.08 -0.40) (end 1.39 -0.40) (angle -90.00) (layer F.SilkS) (width 0.25))\n\
                  )";
    let upgraded = crate::tools::cli::upgrade_legacy_footprint("kicad-cli", legacy, "C0603")
        .await
        .unwrap();
    // KiCad 11 nests it in a `(kicad_footprint_lib …)` (#1760).
    let upgraded = crate::tools::footprint_text(&upgraded);
    assert!(upgraded.starts_with("(footprint "), "{upgraded}");
    assert!(
        upgraded.contains("(mid "),
        "the legacy arc must be converted:\n{upgraded}"
    );
    let pads = extract_pad_definitions(&upgraded).unwrap();
    assert_eq!(pads.len(), 1);
    assert!(!extract_graphic_definitions(&upgraded).unwrap().is_empty());
}
