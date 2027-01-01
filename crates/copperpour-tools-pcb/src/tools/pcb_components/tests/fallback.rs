use super::*;

// ─── File-editing fallback (ported from emolitor's PR #66) ────────────────

/// A library footprint in the exact shape KiCad ships: TAB-indented, name
/// without a library prefix, `REF**` placeholder, no `(at …)`. CRLF, the
/// way KiCad's bundled libraries are written.
pub(super) fn library_footprint() -> String {
    [
        "(footprint \"R_0805_2012Metric\"",
        "\t(version 20260206)",
        "\t(generator \"kicad-footprint-generator\")",
        "\t(layer \"F.Cu\")",
        "\t(descr \"Resistor SMD 0805\")",
        "\t(property \"Reference\" \"REF**\"",
        "\t\t(at 0 -1.65 0)",
        "\t\t(layer \"F.SilkS\")",
        "\t)",
        "\t(property \"Value\" \"R_0805_2012Metric\"",
        "\t\t(at 0 1.65 0)",
        "\t\t(layer \"F.Fab\")",
        "\t)",
        "\t(pad \"1\" smd roundrect",
        "\t\t(at -0.9125 0)",
        "\t\t(size 1.025 1.4)",
        "\t\t(layers \"F.Cu\" \"F.Paste\" \"F.Mask\")",
        "\t)",
        ")",
        "",
    ]
    .join("\r\n")
}

pub(crate) const EMPTY_BOARD: &str = "(kicad_pcb
\t(version 20260206)
\t(generator \"pcbnew\")
\t(net 0 \"\")
)
";

/// A project directory holding a registered `Resistor_SMD.pretty` library
/// with one footprint, plus an empty board. The project fp-lib-table makes
/// `Resistor_SMD:R_0805_2012Metric` resolve hermetically — no global
/// table, no environment.
pub(crate) fn fallback_fixture(dir: &Path) -> std::path::PathBuf {
    let pretty = dir.join("Resistor_SMD.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(
        pretty.join("R_0805_2012Metric.kicad_mod"),
        library_footprint(),
    )
    .unwrap();
    std::fs::write(
        dir.join("fp-lib-table"),
        format!(
            "(fp_lib_table\r\n\t(version 7)\r\n\t(lib (name \"Resistor_SMD\") (type \"KiCad\") (uri \"{}\") (options \"\") (descr \"\"))\r\n)\r\n",
            pretty.to_string_lossy()
        ),
    )
    .unwrap();
    let board = dir.join("b.kicad_pcb");
    std::fs::write(&board, EMPTY_BOARD).unwrap();
    board
}

fn legacy_fallback_fixture(dir: &Path) -> std::path::PathBuf {
    let pretty = dir.join("Legacy.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(
        pretty.join("Socket.kicad_mod"),
        r#"(footprint "Socket" (version 20221018) (generator pcbnew)
  (layer "F.Cu")
  (attr exclude_from_pos_files)
  (fp_text reference "REF**" (at 0 -8.5) (layer "F.SilkS"))
  (fp_text value "Socket" (at 0 8.5) (layer "F.Fab"))
  (pad "1" thru_hole circle (at 0 0) (size 4 4) (drill 3) (layers "*.Cu" "*.Mask"))
  (model "../models/Socket.step"
    (offset (xyz 0 0 0))
    (scale (xyz 1 1 1))
    (rotate (xyz 0 0 0)))
)
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("fp-lib-table"),
        format!(
            "(fp_lib_table\n  (version 7)\n  (lib (name \"Legacy\") (type \"KiCad\") (uri \"{}\") (options \"\") (descr \"\"))\n)\n",
            pretty.to_string_lossy()
        ),
    )
    .unwrap();
    let board = dir.join("legacy.kicad_pcb");
    std::fs::write(&board, EMPTY_BOARD).unwrap();
    board
}

/// Net paren depth, ignoring anything inside quoted strings.
pub(super) fn count_parens(s: &str) -> i32 {
    let (mut depth, mut in_str, mut esc) = (0i32, false, false);
    for ch in s.chars() {
        match ch {
            _ if esc => esc = false,
            '\\' if in_str => esc = true,
            '"' => in_str = !in_str,
            '(' if !in_str => depth += 1,
            ')' if !in_str => depth -= 1,
            _ => {}
        }
    }
    depth
}

#[tokio::test]
async fn unreachable_ipc_falls_back_to_writing_the_board_file() {
    // ipc_address is empty in test_ctx, which classifies as
    // transport-unreachable, and this fresh context has never observed the
    // board live, so the guarded file path is available.
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R7",
        "x": 50.0, "y": 60.0,
    });
    let res = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);

    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["source"], "file");
    assert_eq!(out["placed"], "R7");
    assert!(
        out["warning"]
            .as_str()
            .is_some_and(|w| w.contains("current Copperpour server session")
                && w.contains("crashed or was force-quit")),
        "the fallback must warn that the file was edited directly: {out}"
    );

    let written = std::fs::read_to_string(&board).unwrap();
    assert_eq!(
        written.matches("(footprint \"").count(),
        1,
        "no footprint:\n{written}"
    );
    assert!(
        written.contains("(footprint \"Resistor_SMD:R_0805_2012Metric\""),
        "board should carry the Library:Footprint id:\n{written}"
    );
    assert!(
        written.contains("(at 50 60 0)"),
        "placement missing:\n{written}"
    );
    assert!(
        written.contains("(property \"Reference\" \"R7\""),
        "{written}"
    );
    assert!(
        written.contains("(pad \"1\" smd roundrect"),
        "the full definition must be carried:\n{written}"
    );
    assert!(written.contains("(uuid \""), "board items need a uuid");
    assert_eq!(
        count_parens(&written),
        0,
        "board is no longer balanced:\n{written}"
    );
}

/// KiCad gives a custom pad without a spoke angle 90° in a file of format
/// 20211014 or older, and 45° for a circle anchor in a newer one
/// (`custom_pads_vqfn20_kicad6.README.md`). A KiCad 6 footprint keeps its 90°
/// in a newer board, and KiCad 6, which has no such token, can still read the
/// board it saved.
#[tokio::test]
async fn a_closed_board_keeps_a_kicad_6_custom_pads_spoke_angle() {
    let kicad_6 = include_str!(
        "../../../../../copperpour-core/tests/fixtures/custom_pads_vqfn20_kicad6.kicad_mod"
    );
    let kicad_10 = include_str!(
        "../../../../../copperpour-core/tests/fixtures/custom_pads_vqfn20_kicad10.kicad_mod"
    );
    // Its one custom pad has a rect anchor, so KiCad wrote the 45° it isn't
    // given by default.
    let stated = include_str!(
        "../../../../../copperpour-core/tests/fixtures/issue_300_pqfn8_kicad10.kicad_mod"
    );
    let ninety = Some("90".to_string());
    for (footprint, board_version, expected) in [
        (kicad_6, "20260206", vec![ninety; 8]),
        (stated, "20260206", vec![Some("45".to_string())]),
        (kicad_10, "20260206", vec![None; 8]),
        (kicad_6, "20211014", vec![None; 8]),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let board = fallback_fixture(tmp.path());
        std::fs::write(&board, EMPTY_BOARD.replace("20260206", board_version)).unwrap();
        std::fs::write(
            tmp.path()
                .join("Resistor_SMD.pretty/R_0805_2012Metric.kicad_mod"),
            footprint,
        )
        .unwrap();
        let placed = handle_place_component(
            &json!({
                "board": board, "footprint": "Resistor_SMD:R_0805_2012Metric",
                "reference": "U1", "x": 50.0, "y": 60.0,
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!placed.is_error, "{:?}", placed.content);

        let written = std::fs::read_to_string(&board).unwrap();
        let root = copperpour_sexp::parse_sexp(&written).unwrap();
        let (custom, other): (Vec<_>, Vec<_>) = root
            .find("footprint")
            .unwrap()
            .find_all("pad")
            .into_iter()
            .partition(|pad| pad.get(3).and_then(|shape| shape.as_str()) == Some("custom"));
        let angle = |pad: &&copperpour_sexp::SexpNode| {
            pad.find_str("thermal_bridge_angle").map(str::to_string)
        };
        assert_eq!(
            custom.iter().map(angle).collect::<Vec<_>>(),
            expected,
            "{written}"
        );
        assert!(other.iter().all(|pad| angle(pad).is_none()), "{written}");
    }
}

#[tokio::test]
async fn a_previously_live_board_blocks_place_components_file_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    let before = std::fs::read(&board).unwrap();
    let ctx = test_ctx();
    ctx.board_session.observe_live(&board);
    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R7",
        "x": 50.0,
        "y": 60.0,
    });

    let result = handle_place_component(&args, &ctx).await.unwrap();

    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback")
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

#[tokio::test]
async fn fallback_replaces_legacy_fp_text_reference_and_preserves_models_and_attributes() {
    let tmp = tempfile::tempdir().unwrap();
    let board = legacy_fallback_fixture(tmp.path());
    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Legacy:Socket",
        "reference": "SW1",
        "x": 20.0,
        "y": 30.0,
    });

    let result = handle_place_component(&args, &test_ctx()).await.unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let written = std::fs::read_to_string(&board).unwrap();
    assert!(written.contains("(fp_text reference \"SW1\""), "{written}");
    assert!(!written.contains("REF**"), "{written}");
    assert!(
        written.contains("(attr exclude_from_pos_files)"),
        "{written}"
    );
    assert!(
        written.contains("(model \"../models/Socket.step\""),
        "{written}"
    );
    assert!(copperpour_sexp::parse_sexp(&written).is_ok());
}

#[tokio::test]
async fn fallback_rejects_a_duplicate_reference_without_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1",
        "x": 10.0,
        "y": 20.0,
    });
    let first = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(!first.is_error, "{:?}", first.content);
    let before_duplicate = std::fs::read_to_string(&board).unwrap();

    let duplicate = handle_place_component(
        &json!({
            "board": board.to_string_lossy(),
            "footprint": "Resistor_SMD:R_0805_2012Metric",
            "reference": "R1",
            "x": 30.0,
            "y": 40.0,
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(duplicate.is_error);
    assert!(
        result_text(&duplicate).contains("already exists"),
        "{:?}",
        duplicate.content
    );
    assert_eq!(std::fs::read_to_string(board).unwrap(), before_duplicate);
}

/// A board whose footprint carries a `(property …)` *before* its root
/// `(at …)`, with `angle` chosen so rotating changes the rendered width.
///
/// KiCad's own writer emits `at` before properties and pads, so this shape
/// never comes out of KiCad — but it is legal S-expression, KiCad loads it,
/// and Copperpour reads boards it did not write.
fn board_with_a_property_before_the_root_at(property_angle: &str) -> String {
    format!(
        "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n\
         \x20 (footprint \"Test:R\"\n\
         \x20   (layer \"F.Cu\")\n\
         \x20   (property \"Reference\" \"R1\"\n\
         \x20     (at 0 -1.65{property_angle})\n\
         \x20     (layer \"F.SilkS\")\n\
         \x20     (effects (font (size 1 1)))\n\
         \x20   )\n\
         \x20   (at 10 20 30)\n\
         \x20   (pad \"1\" smd roundrect (at -0.9125 0 30) (size 1 1) (layers \"F.Cu\"))\n\
         \x20 )\n\
         )"
    )
}

/// Rotating must not splice the root `(at …)` at offsets measured before
/// the child rewrite moved them.
///
/// `apply_rotation_to_children` reformats every pad/property/fp_text
/// `(at …)`, and those replacements change length. Running it before the
/// root splice left the root offsets stale by that delta.
///
/// Both directions are covered because they failed differently and only
/// one of them was obviously a failure:
///
/// * shrinking — a −45° property rotating to exactly 0, which `format_at`
///   drops, moving the root four bytes: `(at (at 10 20 75) (pad "1" …`;
/// * growing — a property with no angle at all gaining one, which tripped
///   the root-head check with "placement update changed the footprint
///   root" and gave no hint why.
#[test]
fn rotating_splices_the_root_at_before_the_children_move_it() {
    for (label, property_angle, target, expected_root, expected_property) in [
        ("shrinking", " -45", 75.0, "(at 10 20 75)", "(at 0 -1.65)"),
        // 0° + 240° of delta = 240°, which `rotate_at_block` folds to 60°
        // to keep the text readable. The root becomes -90, KiCad's
        // spelling of 270.
        ("growing", "", 270.0, "(at 10 20 -90)", "(at 0 -1.65 60)"),
    ] {
        let board = board_with_a_property_before_the_root_at(property_angle);
        let updated = prepare_closed_board_footprint_update(
            &board,
            "R1",
            FootprintPlacementUpdate::Rotate { rotation: target },
            FootprintLocks::Include,
        )
        .unwrap_or_else(|error| panic!("{label}: {error:?}"));

        assert!(
            copperpour_sexp::parse_sexp(&updated).is_ok(),
            "{label}: result must still parse\n{updated}"
        );
        assert!(
            updated.contains(expected_root),
            "{label}: root placement\n{updated}"
        );
        assert!(
            updated.contains(expected_property),
            "{label}: property angle\n{updated}"
        );
        assert!(
            !updated.contains("(at (at"),
            "{label}: a splice landed inside another block\n{updated}"
        );
    }
}

/// The root orientation is written the way KiCad writes it, and the
/// children are not.
///
/// Measured, not assumed. Rotating `R1` on the ecc83 demo to 247.5°
/// through this path and then letting KiCad 10.0.5 re-save the board,
/// KiCad rewrote the root `(at …)` as `-112.5` and left both pad angles at
/// `247.5` exactly as this tool had written them. Writing the un-normalised
/// root means a footprint nobody touched shows a diff after the user's
/// next save in KiCad, and it makes this path disagree with the IPC path —
/// which ends up normalised because KiCad does it there.
#[test]
fn the_root_orientation_is_spelled_the_way_kicad_spells_it() {
    for (target, expected) in [
        (247.5, "(at 10 20 -112.5)"),
        (270.0, "(at 10 20 -90)"),
        (180.0, "(at 10 20 180)"),
        (181.0, "(at 10 20 -179)"),
        (90.0, "(at 10 20 90)"),
        (-450.0, "(at 10 20 -90)"),
        (360.0, "(at 10 20)"),
    ] {
        let board = board_with_a_property_before_the_root_at(" -45");
        let updated = prepare_closed_board_footprint_update(
            &board,
            "R1",
            FootprintPlacementUpdate::Rotate { rotation: target },
            FootprintLocks::Include,
        )
        .unwrap_or_else(|error| panic!("{target}: {error:?}"));
        assert!(updated.contains(expected), "{target} =>\n{updated}");
    }

    // A move must not renormalise the angle it is preserving — that would
    // rewrite a root `(at …)` the caller did not ask to change. Checked on
    // a board whose root angle is already outside (-180, 180], which is
    // the only case where the two behaviours differ.
    let board = board_with_a_property_before_the_root_at(" -45")
        .replace("(at 10 20 30)", "(at 10 20 247.5)");
    let moved = prepare_closed_board_footprint_update(
        &board,
        "R1",
        FootprintPlacementUpdate::Move { x: 1.0, y: 2.0 },
        FootprintLocks::Include,
    )
    .expect("move");
    assert!(moved.contains("(at 1 2 247.5)"), "{moved}");
}

/// A reference naming two footprints identifies none of them, and a board
/// Copperpour cannot parse is not one it will write to. Both refuse, both
/// with a structured reason, and both leave the file byte-identical.
///
/// Added because neutering each guard found nothing: the PR describes all
/// three behaviours — missing reference, duplicate reference, unusable
/// board — and only the missing one was exercised, for move or rotate.
#[tokio::test]
async fn a_duplicate_reference_or_an_unparseable_board_refuses_without_writing() {
    let tmp = tempfile::tempdir().unwrap();

    let footprint = "  (footprint \"Test:R\"\n    (layer \"F.Cu\")\n    (at 10 20 30)\n    \
         (property \"Reference\" \"R1\" (at 0 -1.65 30) (layer \"F.SilkS\"))\n    \
         (pad \"1\" smd roundrect (at -0.9125 0 30) (size 1 1) (layers \"F.Cu\"))\n  )";
    let duplicated = tmp.path().join("duplicate.kicad_pcb");
    std::fs::write(
        &duplicated,
        format!(
            "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n{footprint}\n{footprint}\n)"
        ),
    )
    .unwrap();

    let truncated = tmp.path().join("truncated.kicad_pcb");
    std::fs::write(
        &truncated,
        "(kicad_pcb (version 20241229)\n  (footprint \"Test:R\"",
    )
    .unwrap();

    for (label, board, structured_reference) in [
        ("duplicate", &duplicated, true),
        ("truncated", &truncated, false),
    ] {
        let before = std::fs::read_to_string(board).unwrap();
        for tool in ["move", "rotate"] {
            let mut arguments = json!({
                "board": board.to_string_lossy(),
                "reference": "R1",
            });
            let result = if tool == "move" {
                arguments["x"] = json!(40.0);
                arguments["y"] = json!(50.0);
                handle_move_component(&arguments, &test_ctx())
                    .await
                    .unwrap()
            } else {
                arguments["rotation"] = json!(90.0);
                handle_rotate_component(&arguments, &test_ctx())
                    .await
                    .unwrap()
            };

            assert!(result.is_error, "{label}/{tool} must refuse");
            let text = result_text(&result);
            if structured_reference {
                assert!(
                    text.contains("invalid_argument") && text.contains("reference"),
                    "{label}/{tool}: {text}"
                );
            } else {
                assert!(
                    text.contains("Refusing to edit the board"),
                    "{label}/{tool}: {text}"
                );
            }
            assert_eq!(
                std::fs::read_to_string(board).unwrap(),
                before,
                "{label}/{tool} must leave the board byte-identical"
            );
        }
    }
}

/// The same board must survive a move, which does not rewrite children at
/// all — pinned so a future refactor cannot reintroduce the coupling by
/// making the move path share the rotate path's ordering.
#[test]
fn moving_keeps_every_child_untouched() {
    let board = board_with_a_property_before_the_root_at(" -45");
    let updated = prepare_closed_board_footprint_update(
        &board,
        "R1",
        FootprintPlacementUpdate::Move { x: 40.0, y: 50.0 },
        FootprintLocks::Include,
    )
    .expect("move must succeed");

    assert!(updated.contains("(at 40 50 30)"), "{updated}");
    assert!(updated.contains("(at 0 -1.65 -45)"), "{updated}");
    assert!(updated.contains("(at -0.9125 0 30)"), "{updated}");
}

pub(super) async fn placed_fallback_fixture(dir: &Path) -> std::path::PathBuf {
    let board = fallback_fixture(dir);
    let placed = handle_place_component(
        &json!({
            "board": board.to_string_lossy(),
            "footprint": "Resistor_SMD:R_0805_2012Metric",
            "reference": "R1",
            "x": 10.0,
            "y": 20.0,
            "rotation": 30.0,
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!placed.is_error, "{:?}", placed.content);
    board
}

#[tokio::test]
async fn unreachable_ipc_moves_an_existing_footprint_in_the_board_file() {
    let tmp = tempfile::tempdir().unwrap();
    let board = placed_fallback_fixture(tmp.path()).await;

    let moved = handle_move_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "R1",
            "x": 40.0,
            "y": 50.0,
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!moved.is_error, "{:?}", moved.content);
    let result: serde_json::Value =
        serde_json::from_str(&result_text(&moved)).expect("move result must be JSON");
    assert_eq!(result["source"], "file");
    let written = std::fs::read_to_string(board).unwrap();
    assert!(written.contains("(at 40 50 30)"), "{written}");
    assert!(written.contains("(pad \"1\" smd roundrect"), "{written}");
    assert!(copperpour_sexp::parse_sexp(&written).is_ok());
}

#[tokio::test]
async fn unreachable_ipc_rotates_an_existing_footprint_in_the_board_file() {
    let tmp = tempfile::tempdir().unwrap();
    let board = placed_fallback_fixture(tmp.path()).await;

    let rotated = handle_rotate_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "R1",
            "rotation": 270.0,
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!rotated.is_error, "{:?}", rotated.content);
    let result: serde_json::Value =
        serde_json::from_str(&result_text(&rotated)).expect("rotate result must be JSON");
    assert_eq!(result["source"], "file");
    let written = std::fs::read_to_string(board).unwrap();
    // The root orientation is normalised to (-180, 180] because that is
    // what KiCad writes; the pad and text angles are not, because KiCad
    // leaves those alone. Both measured against a real KiCad 10 re-save.
    assert!(written.contains("(at 10 20 -90)"), "{written}");
    assert!(written.contains("(at -0.9125 0 270)"), "{written}");
    assert!(written.contains("(at 0 -1.65 90)"), "{written}");
    assert!(copperpour_sexp::parse_sexp(&written).is_ok());
}

#[tokio::test]
async fn unreachable_ipc_sets_multiple_placements_with_one_file_write() {
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    for (reference, x) in [("R1", 10.0), ("R2", 20.0)] {
        let placed = handle_place_component(
            &json!({
                "board": board.to_string_lossy(),
                "footprint": "Resistor_SMD:R_0805_2012Metric",
                "reference": reference,
                "x": x,
                "y": 20.0,
                "rotation": 0.0,
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!placed.is_error, "{reference}: {:?}", placed.content);
    }

    let result = handle_set_component_placements(
        &json!({
            "board": board.to_string_lossy(),
            "placements": [
                {"reference": "R1", "x": 40.0, "y": 50.0, "rotation": 270.0},
                {"reference": "R2", "x": 60.0, "y": 70.0, "rotation": 45.0}
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let response: serde_json::Value =
        serde_json::from_str(&result_text(&result)).expect("batch result must be JSON");
    assert_eq!(response["source"], "file");
    assert_eq!(response["count"], 2);
    let written = std::fs::read_to_string(&board).unwrap();
    assert!(written.contains("(at 40 50 -90)"), "{written}");
    assert!(written.contains("(at 60 70 45)"), "{written}");
    assert!(copperpour_sexp::parse_sexp(&written).is_ok());

    // The response reports what the file now holds, not what was asked:
    // the requested 270 is stored (and therefore reported) as -90. An
    // echoed 270 here and a -90 in the file would be two different
    // answers for one final state.
    assert_eq!(response["placements"][0]["reference"], "R1");
    assert_eq!(response["placements"][0]["rotation"], -90.0, "{response}");
    assert_eq!(response["placements"][1]["rotation"], 45.0);
    assert_eq!(response["placements"][0]["x"], 40.0);
    assert_eq!(response["placements"][1]["y"], 70.0);
}

#[tokio::test]
async fn placement_batch_is_all_or_nothing_for_missing_and_duplicate_references() {
    let tmp = tempfile::tempdir().unwrap();
    let board = placed_fallback_fixture(tmp.path()).await;
    let before = std::fs::read_to_string(&board).unwrap();

    let missing = handle_set_component_placements(
        &json!({
            "board": board.to_string_lossy(),
            "placements": [
                {"reference": "R1", "x": 40.0, "y": 50.0, "rotation": 90.0},
                {"reference": "R404", "x": 60.0, "y": 70.0, "rotation": 0.0}
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(missing.is_error);
    assert!(result_text(&missing).contains("R404"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);

    let duplicate = handle_set_component_placements(
        &json!({
            "board": board.to_string_lossy(),
            "placements": [
                {"reference": "R1", "x": 40.0, "y": 50.0, "rotation": 90.0},
                {"reference": "R1", "x": 60.0, "y": 70.0, "rotation": 0.0}
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let text = result_text(&duplicate);
    assert!(duplicate.is_error);
    assert!(text.contains("invalid_argument") && text.contains("placements[1].reference"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

#[tokio::test]
async fn closed_board_move_and_rotate_reject_a_missing_reference_without_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let board = placed_fallback_fixture(tmp.path()).await;
    let before = std::fs::read_to_string(&board).unwrap();

    let moved = handle_move_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "R404",
            "x": 40.0,
            "y": 50.0,
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(moved.is_error);
    assert!(result_text(&moved).contains("R404"));
    // Not just "an error": a reference that names nothing on this board is
    // the caller's mistake, so it carries the structured field rather than
    // reaching them as an opaque handler_error (#194's class).
    assert!(
        result_text(&moved).contains("invalid_argument")
            && result_text(&moved).contains("\"field\":\"reference\""),
        "{}",
        result_text(&moved)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);

    let rotated = handle_rotate_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "R404",
            "rotation": 90.0,
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(rotated.is_error);
    assert!(result_text(&rotated).contains("R404"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

#[tokio::test]
async fn reachable_rejection_prevents_placement_file_fallbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let board = placed_fallback_fixture(tmp.path()).await;
    let before = std::fs::read_to_string(&board).unwrap();
    let server = spawn_rejecting_kicad();
    let ctx = ToolContext::new(
        crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );

    let moved = handle_move_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "R1",
            "x": 40.0,
            "y": 50.0,
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(moved.is_error);
    assert!(result_text(&moved).contains("not modified"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);

    let rotated = handle_rotate_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "R1",
            "rotation": 90.0,
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(rotated.is_error);
    assert!(result_text(&rotated).contains("not modified"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);

    let batch = handle_set_component_placements(
        &json!({
            "board": board.to_string_lossy(),
            "placements": [
                {"reference": "R1", "x": 40.0, "y": 50.0, "rotation": 90.0}
            ]
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(batch.is_error);
    assert!(result_text(&batch).contains("not modified"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

pub(super) const FLIP_FOOTPRINT: &str = r#"(footprint "Test:Flip"
  (layer "F.Cu")
  (at 10 20 30)
  (property "Reference" "U1"
    (at 1 -2 40)
    (layer "F.SilkS")
    (effects (font (size 1 1)) (justify left))
  )
  (fp_line (start 1 2) (end 3 4)
    (stroke (width 0.1) (type solid))
    (layer "F.SilkS")
  )
  (fp_arc (start 1 2) (mid 3 4) (end 5 6)
    (stroke (width 0.1) (type solid))
    (layer "F.Fab")
  )
  (fp_poly (pts (xy 1 2) (xy 3 4) (xy 5 6))
    (stroke (width 0.1) (type solid))
    (fill no)
    (layer "F.CrtYd")
  )
  (pad "1" smd roundrect (at 2 3 50) (size 1 2)
    (layers "F.Cu" "F.Paste" "F.Mask")
    (roundrect_rratio 0.25)
  )
  (model "../models/Test.step"
    (offset (xyz 0 0 0))
    (scale (xyz 1 1 1))
    (rotate (xyz 0 0 90))
  )
)"#;

#[test]
fn stale_board_source_is_rejected_without_overwriting_newer_content() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("board.kicad_pcb");
    std::fs::write(&board, EMPTY_BOARD).unwrap();
    let replacement = EMPTY_BOARD.replace(
        "\n)\n",
        "\n\t(footprint \"Legacy:Socket\" (layer \"F.Cu\"))\n)\n",
    );
    let newer = EMPTY_BOARD.replace("(net 0 \"\")", "(net 0 \"\")\n\t(net 1 \"GND\")");
    std::fs::write(&board, &newer).unwrap();

    let error = persist_board_replacement(&board, EMPTY_BOARD, &replacement)
        .expect_err("a stale expected board must conflict");

    assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
    assert_eq!(std::fs::read_to_string(board).unwrap(), newer);
}

#[tokio::test]
async fn stale_closed_board_move_is_rejected_without_overwriting_newer_content() {
    let tmp = tempfile::tempdir().unwrap();
    let board = placed_fallback_fixture(tmp.path()).await;
    let expected = std::fs::read_to_string(&board).unwrap();
    let replacement = prepare_closed_board_footprint_update(
        &expected,
        "R1",
        FootprintPlacementUpdate::Move { x: 40.0, y: 50.0 },
        FootprintLocks::Include,
    )
    .unwrap();
    let newer = expected.replace("(net 0 \"\")", "(net 0 \"\")\n\t(net 1 \"GND\")");
    std::fs::write(&board, &newer).unwrap();

    let error = persist_board_replacement(&board, &expected, &replacement)
        .expect_err("a stale move source must conflict");

    assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
    assert_eq!(std::fs::read_to_string(board).unwrap(), newer);
}

#[tokio::test]
async fn fallback_placement_rotation_reaches_the_pads() {
    // A rotated placement whose pads keep angle 0 trips KiCad's own
    // lib_footprint_mismatch check, so the rotation has to reach them.
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1", "x": 10.0, "y": 20.0, "rotation": -90.0,
    });
    let res = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(!res.is_error, "{:?}", res.content);

    let out = std::fs::read_to_string(&board).unwrap();
    assert!(out.contains("(at 10 20 -90)"), "footprint angle:\n{out}");
    assert!(out.contains("(at -0.9125 0 270)"), "pad angle:\n{out}");
    assert!(
        out.contains("(at 0 -1.65 90)"),
        "readable text angle:\n{out}"
    );
}

#[tokio::test]
async fn a_truncated_board_is_refused_rather_than_rewritten() {
    // rfind(')') picks the insert point, so a board that is not one closed
    // (kicad_pcb …) form would silently gain a footprint outside the root
    // expression. Nothing should be written in that case.
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    let truncated = "(kicad_pcb (version 20241229) (generator \"test\")";
    std::fs::write(&board, truncated).unwrap();

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1", "x": 1.0, "y": 2.0,
    });
    let result = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(
        result.is_error,
        "a malformed board must not be written back"
    );
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("malformed_file")
    );
    let body = result_text(&result);
    assert!(
        body.contains("balanced"),
        "error should explain why: {body}"
    );
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        truncated,
        "board must be left exactly as it was"
    );
}

/// Force LF, whatever the checkout did to this source file's literals.
fn lf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// Force CRLF, likewise.
fn crlf(s: &str) -> String {
    lf(s).replace('\n', "\r\n")
}

#[tokio::test]
async fn a_crlf_board_stays_crlf() {
    // KiCad writes these files CRLF on Windows, so placing into a CRLF
    // board must not leave two conventions in it.
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    std::fs::write(&board, crlf(EMPTY_BOARD)).unwrap();

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1", "x": 1.0, "y": 2.0,
    });
    let res = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);

    let out = std::fs::read_to_string(&board).unwrap();
    assert!(
        out.contains("(pad \"1\" smd roundrect"),
        "footprint missing"
    );
    let bare_lf = out
        .match_indices('\n')
        .filter(|(i, _)| *i == 0 || out.as_bytes()[i - 1] != b'\r')
        .count();
    assert_eq!(
        bare_lf, 0,
        "a CRLF board gained {bare_lf} bare LF line endings:\n{out:?}"
    );
}

#[tokio::test]
async fn an_lf_board_stays_lf() {
    // The reverse: a CRLF library footprint must not drag \r into an LF
    // board, which is the common case on Linux and macOS.
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    std::fs::write(&board, lf(EMPTY_BOARD)).unwrap();

    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1", "x": 1.0, "y": 2.0,
    });
    let res = handle_place_component(&args, &test_ctx()).await.unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);

    let out = std::fs::read_to_string(&board).unwrap();
    assert!(
        out.contains("(pad \"1\" smd roundrect"),
        "footprint missing"
    );
    assert!(
        !out.contains('\r'),
        "a CRLF library footprint dragged \\r into an LF board:\n{out:?}"
    );
}

/// A rep0 endpoint that completes every round-trip with an error status —
/// a live KiCAD saying no. Placement must fail closed: error out, and
/// leave the board file alone.
pub(super) fn spawn_rejecting_kicad() -> crate::test_support::MockIpcServer {
    crate::test_support::MockIpcServer::spawn("rejecting-component", |_| {
        copperpour_ipc::proto::kiapi::common::ApiResponse {
            status: Some(copperpour_ipc::proto::kiapi::common::ApiResponseStatus {
                status: copperpour_ipc::proto::kiapi::common::ApiStatusCode::AsBadRequest as i32,
                error_message: "mock rejects everything".to_string(),
            }),
            header: None,
            message: None,
        }
    })
}

#[tokio::test]
async fn a_reachable_kicad_that_rejects_never_touches_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let board = fallback_fixture(tmp.path());
    let board_before = std::fs::read_to_string(&board).unwrap();

    let server = spawn_rejecting_kicad();
    let ctx = ToolContext::new(
        crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );
    let args = json!({
        "board": board.to_string_lossy(),
        "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1", "x": 1.0, "y": 2.0,
    });
    let res = handle_place_component(&args, &ctx).await.unwrap();
    assert!(res.is_error, "a rejection must not be reported as success");
    let text = result_text(&res);
    assert!(
        text.contains("rejected the placement") && text.contains("not modified"),
        "the error must say the file was left alone: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        board_before,
        "a reachable KiCAD that says no must never trigger the file fallback"
    );
}

// ─── Closed-board batch indexing (#1486) ─────────────────────────────────

/// Exact pre-#1486 root-pose scan kept as a test oracle.
fn footprint_root_at_before_1486(content: &str, reference: &str) -> Option<(f64, f64, f64)> {
    copperpour_sexp::writer::find_direct_child_blocks(content, "kicad_pcb")
        .into_iter()
        .filter_map(|(start, end)| copperpour_sexp::parse_sexp(&content[start..end]).ok())
        .filter(|node| node.head() == Some("footprint"))
        .find(|node| {
            copperpour_sexp::board::footprint_reference(node).as_deref() == Some(reference)
        })
        .and_then(|node| copperpour_sexp::board::footprint_placement(&node).ok())
}

/// Exact pre-#1486 single-footprint board updater kept as a test oracle.
fn prepare_closed_board_footprint_update_before_1486(
    content: &str,
    reference: &str,
    update: FootprintPlacementUpdate,
) -> Result<String, ClosedBoardError> {
    if let Err(reason) = check_single_board_form(content) {
        return Err(ClosedBoardError::Unusable(reason.to_string()));
    }

    let mut matched = None;
    for (start, end) in copperpour_sexp::writer::find_direct_child_blocks(content, "kicad_pcb") {
        let block = &content[start..end];
        let footprint = match copperpour_sexp::parse_sexp(block) {
            Ok(node) if node.head() == Some("footprint") => node,
            _ => continue,
        };
        if copperpour_sexp::board::footprint_reference(&footprint).as_deref() == Some(reference)
            && matched.replace((start, end)).is_some()
        {
            return Err(ClosedBoardError::ReferenceAmbiguous(reference.to_string()));
        }
    }

    let (start, end) =
        matched.ok_or_else(|| ClosedBoardError::ReferenceNotFound(reference.to_string()))?;
    let replacement = update_footprint_placement(&content[start..end], update)
        .map_err(|error| ClosedBoardError::Unusable(format!("{error:#}")))?;
    let updated = copperpour_sexp::writer::apply_edits(
        content.to_string(),
        vec![copperpour_sexp::SexpEdit::replace(
            start,
            end,
            copperpour_sexp::writer::as_written_into(&replacement, content),
        )],
    );
    if let Err(reason) = check_single_board_form(&updated) {
        return Err(ClosedBoardError::Unusable(format!(
            "updating '{reference}' would have produced {reason}"
        )));
    }
    Ok(updated)
}

/// Exact pre-#1486 batch updater kept as a test oracle.
fn place_closed_board_footprints_before_1486(
    content: &str,
    placements: &[copperpour_ipc::types::IpcFootprintPlacement],
) -> Result<(String, Vec<copperpour_ipc::types::IpcFootprintPlacement>), ClosedBoardError> {
    let mut updated = content.to_string();
    for placement in placements {
        updated = prepare_closed_board_footprint_update_before_1486(
            &updated,
            &placement.reference,
            FootprintPlacementUpdate::Set {
                x: placement.x,
                y: placement.y,
                rotation: placement.rotation,
            },
        )?;
    }
    let mut applied = Vec::with_capacity(placements.len());
    for placement in placements {
        let root_at =
            footprint_root_at_before_1486(&updated, &placement.reference).ok_or_else(|| {
                ClosedBoardError::Unusable(format!(
                    "footprint '{}' was updated but cannot be read back from the updated board",
                    placement.reference
                ))
            })?;
        applied.push(copperpour_ipc::types::IpcFootprintPlacement {
            reference: placement.reference.clone(),
            x: root_at.0,
            y: root_at.1,
            rotation: root_at.2,
        });
    }
    Ok((updated, applied))
}

fn closed_board_error_shape(error: ClosedBoardError) -> (&'static str, String) {
    match error {
        ClosedBoardError::ReferenceNotFound(r) => ("ReferenceNotFound", r),
        ClosedBoardError::ReferenceAmbiguous(r) => ("ReferenceAmbiguous", r),
        ClosedBoardError::Unusable(reason) => ("Unusable", reason),
        ClosedBoardError::AmbiguousTarget {
            reference, reason, ..
        } => ("AmbiguousTarget", format!("{reference}: {reason}")),
        ClosedBoardError::StaleTarget { target, reason } => {
            ("StaleTarget", format!("{target}: {reason}"))
        }
        ClosedBoardError::FlipBlocked(reason) => ("FlipBlocked", reason),
        ClosedBoardError::LockedFootprints { operation, reason } => {
            ("LockedFootprints", format!("{operation}: {reason}"))
        }
        ClosedBoardError::Io(e) => ("Io", format!("{e:#}")),
    }
}

fn append_before_board_close(board: &str, extra: &str) -> String {
    let close = board.rfind(')').expect("board closing paren");
    let mut out = String::with_capacity(board.len() + extra.len() + 2);
    out.push_str(&board[..close]);
    out.push_str(extra);
    out.push_str(&board[close..]);
    out
}

fn collect_unique_references(content: &str) -> Vec<String> {
    let mut counts = std::collections::HashMap::<String, usize>::new();
    let mut order = Vec::new();
    for (start, end) in
        copperpour_sexp::writer::direct_children_with_tag(content, "kicad_pcb", "footprint")
    {
        if let Ok(fp) = copperpour_sexp::parse_sexp(&content[start..end])
            && let Some(reference) = copperpour_sexp::board::footprint_reference(&fp)
        {
            let count = counts.entry(reference.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                order.push(reference);
            }
        }
    }
    order
        .into_iter()
        .filter(|r| counts.get(r).copied() == Some(1))
        .collect()
}

fn assert_line_ending_pure(label: &str, text: &str, expect_crlf: bool) {
    if expect_crlf {
        let bare_lf = text
            .match_indices('\n')
            .filter(|(i, _)| *i == 0 || text.as_bytes()[i - 1] != b'\r')
            .count();
        assert_eq!(
            bare_lf, 0,
            "{label}: expected pure CRLF, found {bare_lf} bare LF"
        );
    } else {
        assert!(!text.contains('\r'), "{label}: expected pure LF, found CR");
    }
}

#[test]
fn closed_board_batch_matches_pre_1486_output_and_poses() {
    use copperpour_ipc::types::IpcFootprintPlacement;

    let extra_footprints = concat!(
        "\t(footprint \"Test:Dup\"\n",
        "\t\t(layer \"F.Cu\")\n",
        "\t\t(at 1 2 0)\n",
        "\t\t(property \"Reference\" \"REF**\" (at 0 -1 0) (layer \"F.SilkS\"))\n",
        "\t)\n",
        "\t(footprint \"Test:Dup\"\n",
        "\t\t(layer \"F.Cu\")\n",
        "\t\t(at 3 4 0)\n",
        "\t\t(property \"Reference\" \"REF**\" (at 0 -1 0) (layer \"F.SilkS\"))\n",
        "\t)\n",
        "\t(footprint \"Test:NoRef\"\n",
        "\t\t(layer \"F.Cu\")\n",
        "\t\t(at 5 6 0)\n",
        "\t)\n",
    );

    let fixtures = [
        (
            "pic_programmer",
            include_str!("../../../../../copperpour-sexp/tests/fixtures/pic_programmer.kicad_pcb"),
        ),
        (
            "pic_programmer_10_99",
            include_str!(
                "../../../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/pic_programmer.kicad_pcb"
            ),
        ),
    ];

    for (name, raw) in fixtures {
        let with_extras = append_before_board_close(raw, extra_footprints);
        let refs = collect_unique_references(&with_extras);
        assert!(
            refs.len() >= 6,
            "{name}: expected at least 6 unique footprints"
        );
        // Non-file-order batch with angle normalization and a repeated reference.
        let batch = vec![
            IpcFootprintPlacement {
                reference: refs[4].clone(),
                x: 111.5,
                y: 222.25,
                rotation: 270.0,
            },
            IpcFootprintPlacement {
                reference: refs[1].clone(),
                x: 33.0,
                y: 44.0,
                rotation: 360.0,
            },
            IpcFootprintPlacement {
                reference: refs[3].clone(),
                x: 55.0,
                y: 66.0,
                rotation: 45.0,
            },
            // Repeated reference in the same batch overrides the first entry.
            IpcFootprintPlacement {
                reference: refs[4].clone(),
                x: 77.5,
                y: 88.25,
                rotation: 180.0,
            },
            IpcFootprintPlacement {
                reference: refs[0].clone(),
                x: 99.0,
                y: 12.5,
                rotation: 270.0,
            },
        ];

        for (eol_label, expect_crlf, board) in [
            ("lf", false, lf(&with_extras)),
            ("crlf", true, crlf(&with_extras)),
        ] {
            let label = format!("{name}/{eol_label}");
            let (before_updated, before_applied) =
                place_closed_board_footprints_before_1486(&board, &batch)
                    .unwrap_or_else(|e| panic!("{label} before: {e:?}"));
            let (after_updated, after_applied) = place_closed_board_footprints(&board, &batch)
                .unwrap_or_else(|e| panic!("{label} after: {e:?}"));

            assert_eq!(after_updated, before_updated, "{label}: board bytes differ");
            assert_eq!(
                after_applied, before_applied,
                "{label}: applied poses differ"
            );
            assert_line_ending_pure(&label, &after_updated, expect_crlf);
            assert!(check_single_board_form(&after_updated).is_ok());

            // 270.0 -> -90.0, 360.0 -> 0.0, repeated reference holds second update.
            assert_eq!(after_applied[4].rotation, -90.0, "{label}");
            assert_eq!(after_applied[1].rotation, 0.0, "{label}");
            assert_eq!(after_applied[0].x, 77.5, "{label}");
            assert_eq!(after_applied[0].y, 88.25, "{label}");
            assert_eq!(after_applied[0].rotation, 180.0, "{label}");
            assert_eq!(after_applied[3].x, 77.5, "{label}");
            assert_eq!(after_applied[3].rotation, 180.0, "{label}");
        }
    }
}

#[test]
fn closed_board_errors_match_pre_1486() {
    use copperpour_ipc::types::IpcFootprintPlacement;

    let base_board = concat!(
        "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n",
        "\t(footprint \"Test:R\" (layer \"F.Cu\") (at 10 20 30)\n",
        "\t\t(property \"Reference\" \"R1\" (at 0 -1 30) (layer \"F.SilkS\"))\n",
        "\t\t(pad \"1\" smd roundrect (at -0.5 0 30) (size 1 1) (layers \"F.Cu\"))\n",
        "\t)\n",
        "\t(footprint \"Test:Dup\" (layer \"F.Cu\") (at 1 2 0)\n",
        "\t\t(property \"Reference\" \"D1\" (at 0 -1 0) (layer \"F.SilkS\"))\n",
        "\t)\n",
        "\t(footprint \"Test:Dup\" (layer \"F.Cu\") (at 3 4 0)\n",
        "\t\t(property \"Reference\" \"D1\" (at 0 -1 0) (layer \"F.SilkS\"))\n",
        "\t)\n",
        "\t(footprint \"Test:NoAt\" (layer \"F.Cu\")\n",
        "\t\t(property \"Reference\" \"BAD1\" (at 0 -1 0) (layer \"F.SilkS\"))\n",
        "\t)\n",
        ")\n",
    );

    let cases = [
        (
            "missing_reference",
            base_board,
            vec![IpcFootprintPlacement {
                reference: "R404".to_string(),
                x: 1.0,
                y: 2.0,
                rotation: 0.0,
            }],
        ),
        (
            "ambiguous_reference",
            base_board,
            vec![IpcFootprintPlacement {
                reference: "D1".to_string(),
                x: 1.0,
                y: 2.0,
                rotation: 0.0,
            }],
        ),
        (
            "malformed_board",
            "(kicad_pcb (version 20241229)",
            vec![IpcFootprintPlacement {
                reference: "R1".to_string(),
                x: 1.0,
                y: 2.0,
                rotation: 0.0,
            }],
        ),
        (
            "malformed_footprint_precedes_missing_reference",
            base_board,
            vec![
                IpcFootprintPlacement {
                    reference: "BAD1".to_string(),
                    x: 1.0,
                    y: 2.0,
                    rotation: 0.0,
                },
                IpcFootprintPlacement {
                    reference: "R404".to_string(),
                    x: 3.0,
                    y: 4.0,
                    rotation: 0.0,
                },
            ],
        ),
    ];

    for (label, board, placements) in cases {
        let before = place_closed_board_footprints_before_1486(board, &placements)
            .expect_err("before must error");
        let after =
            place_closed_board_footprints(board, &placements).expect_err("after must error");
        assert_eq!(
            closed_board_error_shape(after),
            closed_board_error_shape(before),
            "{label}: error mismatch"
        );
    }

    // Single-footprint Move and Rotate parity (both success and error).
    for (label, reference, update) in [
        (
            "move_ok",
            "R1",
            FootprintPlacementUpdate::Move { x: 40.0, y: 50.0 },
        ),
        (
            "rotate_ok",
            "R1",
            FootprintPlacementUpdate::Rotate { rotation: 270.0 },
        ),
        (
            "move_missing",
            "R404",
            FootprintPlacementUpdate::Move { x: 40.0, y: 50.0 },
        ),
        (
            "rotate_ambiguous",
            "D1",
            FootprintPlacementUpdate::Rotate { rotation: 90.0 },
        ),
    ] {
        let before =
            prepare_closed_board_footprint_update_before_1486(base_board, reference, update);
        let after = prepare_closed_board_footprint_update(
            base_board,
            reference,
            update,
            FootprintLocks::Include,
        );
        match (before, after) {
            (Ok(b), Ok(a)) => assert_eq!(a, b, "{label}: output mismatch"),
            (Err(b), Err(a)) => assert_eq!(
                closed_board_error_shape(a),
                closed_board_error_shape(b),
                "{label}: error mismatch"
            ),
            (b, a) => panic!("{label}: result mismatch before={b:?} after={a:?}"),
        }
    }
}

#[tokio::test]
async fn closed_board_dry_run_matches_apply_and_refuses_invalid_inputs() {
    use copperpour_ipc::types::IpcFootprintPlacement;

    let tmp = tempfile::tempdir().unwrap();
    let fixture = include_str!(
        "../../../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/pic_programmer.kicad_pcb"
    );
    let board_path = tmp.path().join("pic_programmer_10_99.kicad_pcb");
    std::fs::write(&board_path, fixture).unwrap();

    let refs = collect_unique_references(fixture);
    assert!(refs.len() >= 3);
    let (r0, r1, r2) = (refs[0].clone(), refs[1].clone(), refs[2].clone());
    let before_pose = |r: &str| footprint_root_at_before_1486(fixture, r).expect("initial pose");

    // 1. Batch set dry run.
    let batch_placements = vec![
        IpcFootprintPlacement {
            reference: r2.clone(),
            x: 120.5,
            y: 45.25,
            rotation: 270.0,
        },
        IpcFootprintPlacement {
            reference: r0.clone(),
            x: 80.0,
            y: 90.0,
            rotation: 360.0,
        },
    ];
    let (expected_updated, expected_applied) =
        place_closed_board_footprints(fixture, &batch_placements).unwrap();
    let dry_batch = handle_set_component_placements(
        &json!({
            "board": board_path.to_string_lossy(),
            "dry_run": true,
            "placements": [
                {"reference": r2, "x": 120.5, "y": 45.25, "rotation": 270.0},
                {"reference": r0, "x": 80.0, "y": 90.0, "rotation": 360.0}
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!dry_batch.is_error, "{:?}", dry_batch.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&dry_batch)).unwrap();
    assert_eq!(out["dry_run"], true);
    assert_eq!(out["source"], "file");
    assert_eq!(out["copper_check"]["status"], "not_run");
    assert_eq!(out["count"], 2);
    let expected_targets = [(120.5, 45.25, -90.0), (80.0, 90.0, 0.0)];
    for (idx, (applied, (exp_x, exp_y, exp_rot))) in
        expected_applied.iter().zip(expected_targets).enumerate()
    {
        let initial = before_pose(&applied.reference);
        let entry = &out["placements"][idx];
        assert_eq!(entry["reference"], applied.reference);
        assert_eq!(entry["current"]["x"], initial.0);
        assert_eq!(entry["current"]["y"], initial.1);
        assert_eq!(entry["current"]["rotation"], initial.2);
        assert_eq!(entry["target"]["x"], exp_x);
        assert_eq!(entry["target"]["y"], exp_y);
        assert_eq!(entry["target"]["rotation"], exp_rot);
        assert_eq!(entry["target"]["x"], applied.x);
        assert_eq!(entry["target"]["y"], applied.y);
        assert_eq!(entry["target"]["rotation"], applied.rotation);
    }
    assert_eq!(
        footprint_root_at_before_1486(&expected_updated, &r2).map(|p| p.2),
        Some(-90.0)
    );
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), fixture);

    // 2. Move dry run.
    let initial_r1 = before_pose(&r1);
    let dry_move = handle_move_component(
        &json!({
            "board": board_path.to_string_lossy(),
            "dry_run": true,
            "reference": r1,
            "x": 15.5,
            "y": 25.5
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!dry_move.is_error, "{:?}", dry_move.content);
    let move_out: serde_json::Value = serde_json::from_str(&result_text(&dry_move)).unwrap();
    assert_eq!(move_out["source"], "file");
    assert_eq!(move_out["copper_check"]["status"], "not_run");
    assert_eq!(move_out["placements"][0]["current"]["x"], initial_r1.0);
    assert_eq!(move_out["placements"][0]["current"]["y"], initial_r1.1);
    assert_eq!(
        move_out["placements"][0]["current"]["rotation"],
        initial_r1.2
    );
    assert_eq!(move_out["placements"][0]["target"]["x"], 15.5);
    assert_eq!(move_out["placements"][0]["target"]["y"], 25.5);
    assert_eq!(
        move_out["placements"][0]["target"]["rotation"],
        initial_r1.2
    );
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), fixture);

    // 3. Rotate dry run.
    let dry_rotate = handle_rotate_component(
        &json!({
            "board": board_path.to_string_lossy(),
            "dry_run": true,
            "reference": r1,
            "rotation": 270.0
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!dry_rotate.is_error, "{:?}", dry_rotate.content);
    let rot_out: serde_json::Value = serde_json::from_str(&result_text(&dry_rotate)).unwrap();
    assert_eq!(rot_out["source"], "file");
    assert_eq!(rot_out["copper_check"]["status"], "not_run");
    assert_eq!(
        rot_out["placements"][0]["current"]["rotation"],
        initial_r1.2
    );
    assert_eq!(rot_out["placements"][0]["target"]["x"], initial_r1.0);
    assert_eq!(rot_out["placements"][0]["target"]["y"], initial_r1.1);
    assert_eq!(rot_out["placements"][0]["target"]["rotation"], -90.0);
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), fixture);

    // 3b. Repeated reference with Move followed by Rotate must chain from the
    // staged replacement block so the final pose keeps both changes.
    let chained_updates = vec![
        (
            r1.clone(),
            FootprintPlacementUpdate::Move { x: 142.5, y: 63.25 },
        ),
        (
            r1.clone(),
            FootprintPlacementUpdate::Rotate { rotation: 270.0 },
        ),
    ];
    let chained_before = closed_board_dry_run_before_1486(&board_path, &chained_updates).unwrap();
    let chained_res = closed_board_dry_run(
        &board_path,
        &chained_updates,
        FootprintLocks::Include,
        &crate::tools::pcb_board::NoLiveBoard::Unreachable,
    )
    .unwrap();
    assert!(!chained_res.is_error, "{:?}", chained_res.content);
    let chained_out: serde_json::Value = serde_json::from_str(&result_text(&chained_res)).unwrap();
    assert_eq!(chained_out["source"], "file");
    assert_eq!(chained_out["copper_check"]["status"], "not_run");
    assert_eq!(
        chained_out["placements"],
        serde_json::Value::Array(chained_before)
    );
    for idx in 0..2 {
        let entry = &chained_out["placements"][idx];
        assert_eq!(entry["reference"], r1);
        assert_eq!(entry["current"]["x"], initial_r1.0);
        assert_eq!(entry["current"]["y"], initial_r1.1);
        assert_eq!(entry["current"]["rotation"], initial_r1.2);
        assert_eq!(entry["target"]["x"], 142.5);
        assert_eq!(entry["target"]["y"], 63.25);
        assert_eq!(entry["target"]["rotation"], -90.0);
    }
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), fixture);

    // 4. Structured refusals on missing, ambiguous, and malformed inputs.
    let missing = handle_move_component(
        &json!({
            "board": board_path.to_string_lossy(),
            "dry_run": true,
            "reference": "MISSING404",
            "x": 1.0,
            "y": 2.0
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(missing.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&missing).as_deref(),
        Some("invalid_argument")
    );
    let missing_text = result_text(&missing);
    assert!(
        missing_text.contains("MISSING404") && missing_text.contains("not modified"),
        "missing refusal diagnostic: {missing_text}"
    );

    let dup_board = tmp.path().join("dup.kicad_pcb");
    std::fs::write(
        &dup_board,
        append_before_board_close(
            fixture,
            "\t(footprint \"Test:Dup\" (layer \"F.Cu\") (at 1 2 0)\n\t\t(property \"Reference\" \"DUP1\" (at 0 -1 0) (layer \"F.SilkS\"))\n\t)\n\t(footprint \"Test:Dup\" (layer \"F.Cu\") (at 3 4 0)\n\t\t(property \"Reference\" \"DUP1\" (at 0 -1 0) (layer \"F.SilkS\"))\n\t)\n",
        ),
    )
    .unwrap();
    let ambiguous = handle_rotate_component(
        &json!({
            "board": dup_board.to_string_lossy(),
            "dry_run": true,
            "reference": "DUP1",
            "rotation": 90.0
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(ambiguous.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&ambiguous).as_deref(),
        Some("invalid_argument")
    );
    let ambiguous_text = result_text(&ambiguous);
    assert!(
        ambiguous_text.contains("DUP1")
            && ambiguous_text.contains("more than once")
            && ambiguous_text.contains("not modified"),
        "ambiguous refusal diagnostic: {ambiguous_text}"
    );

    let bad_board = tmp.path().join("bad.kicad_pcb");
    std::fs::write(&bad_board, "(kicad_pcb (version 20241229)").unwrap();
    let malformed = handle_set_component_placements(
        &json!({
            "board": bad_board.to_string_lossy(),
            "dry_run": true,
            "placements": [{"reference": "R1", "x": 1.0, "y": 2.0, "rotation": 0.0}]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(malformed.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&malformed).as_deref(),
        Some("malformed_file")
    );
    let malformed_text = result_text(&malformed);
    assert!(
        malformed_text.contains("Refusing to edit") && malformed_text.contains("not modified"),
        "malformed refusal diagnostic: {malformed_text}"
    );
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), fixture);
}

fn closed_board_dry_run_before_1486(
    board_path: &Path,
    updates: &[(String, FootprintPlacementUpdate)],
) -> Result<Vec<serde_json::Value>, ClosedBoardError> {
    let content = read_closed_board(board_path)?;
    let mut updated = content.clone();
    for (reference, update) in updates {
        updated = prepare_closed_board_footprint_update_before_1486(&updated, reference, *update)?;
    }
    updates
        .iter()
        .map(|(reference, _)| {
            let pose = |text: &str| {
                footprint_root_at_before_1486(text, reference)
                    .map(|(x, y, rotation)| json!({ "x": x, "y": y, "rotation": rotation }))
            };
            match (pose(&content), pose(&updated)) {
                (Some(current), Some(target)) => Ok(json!({
                    "reference": reference,
                    "current": current,
                    "target": target,
                })),
                _ => Err(ClosedBoardError::Unusable(format!(
                    "footprint '{reference}' has no readable root placement"
                ))),
            }
        })
        .collect()
}

#[test]
#[ignore = "timing: set COPPERPOUR_CLOSED_BOARD_BENCH to a .kicad_pcb file and build with --release"]
fn closed_board_placement_timing() {
    use copperpour_ipc::types::IpcFootprintPlacement;
    use std::time::Instant;

    let path_str = std::env::var("COPPERPOUR_CLOSED_BOARD_BENCH")
        .expect("set COPPERPOUR_CLOSED_BOARD_BENCH to a .kicad_pcb path");
    let board_path = std::path::PathBuf::from(&path_str);
    let content = std::fs::read_to_string(&board_path).expect("read benchmark board");
    let refs = collect_unique_references(&content);
    assert!(!refs.is_empty(), "benchmark board has no unique footprints");

    let mut counts: Vec<usize> = [1, 10, 50].into_iter().map(|c| c.min(refs.len())).collect();
    counts.dedup();

    let reason = crate::tools::pcb_board::NoLiveBoard::Unreachable;
    println!(
        "### Board: `{path_str}` ({} bytes, {} unique footprints)\n",
        content.len(),
        refs.len()
    );
    println!("| Mode | Count | Before (ms) | After (ms) | Speedup |");
    println!("|---|---:|---:|---:|---:|");

    for count in counts {
        let placements: Vec<IpcFootprintPlacement> = refs[..count]
            .iter()
            .enumerate()
            .map(|(i, reference)| IpcFootprintPlacement {
                reference: reference.clone(),
                x: 100.0 + i as f64 * 1.5,
                y: 50.0 + i as f64 * 0.75,
                rotation: if i % 2 == 0 { 270.0 } else { 45.0 },
            })
            .collect();
        let dry_updates: Vec<(String, FootprintPlacementUpdate)> = placements
            .iter()
            .map(|p| {
                (
                    p.reference.clone(),
                    FootprintPlacementUpdate::Set {
                        x: p.x,
                        y: p.y,
                        rotation: p.rotation,
                    },
                )
            })
            .collect();

        // Apply timing + byte-identity check.
        let t0 = Instant::now();
        let (before_updated, before_applied) =
            place_closed_board_footprints_before_1486(&content, &placements).unwrap();
        let before_apply_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let (after_updated, after_applied) =
            place_closed_board_footprints(&content, &placements).unwrap();
        let after_apply_ms = t1.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(
            after_updated, before_updated,
            "apply bytes differ at count={count}"
        );
        assert_eq!(
            after_applied, before_applied,
            "apply poses differ at count={count}"
        );

        println!(
            "| apply | {count} | {before_apply_ms:.2} | {after_apply_ms:.2} | {:.1}x |",
            before_apply_ms / after_apply_ms.max(1e-6)
        );

        // Dry-run timing + pose-parity check.
        let t2 = Instant::now();
        let before_dry = closed_board_dry_run_before_1486(&board_path, &dry_updates).unwrap();
        let before_dry_ms = t2.elapsed().as_secs_f64() * 1000.0;

        let t3 = Instant::now();
        let after_dry_res =
            closed_board_dry_run(&board_path, &dry_updates, FootprintLocks::Include, &reason)
                .unwrap();
        let after_dry_ms = t3.elapsed().as_secs_f64() * 1000.0;
        assert!(!after_dry_res.is_error, "{:?}", after_dry_res.content);
        let after_dry_json: serde_json::Value =
            serde_json::from_str(&result_text(&after_dry_res)).unwrap();
        assert_eq!(
            after_dry_json["placements"],
            serde_json::Value::Array(before_dry),
            "dry-run poses differ at count={count}"
        );

        println!(
            "| dry-run | {count} | {before_dry_ms:.2} | {after_dry_ms:.2} | {:.1}x |",
            before_dry_ms / after_dry_ms.max(1e-6)
        );
    }
}
