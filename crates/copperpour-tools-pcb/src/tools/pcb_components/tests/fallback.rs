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
    let ctx = ToolContext::<crate::tools::Standalone>::new(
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
    let ctx = ToolContext::<crate::tools::Standalone>::new(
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
