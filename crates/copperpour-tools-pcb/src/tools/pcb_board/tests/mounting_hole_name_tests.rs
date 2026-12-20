//! Issue #462: `add_mounting_hole` wrote `MountingHole:MountingHole_{drill:.1}mm`.
//! KiCad 10 ships no plain `MountingHole_3.2mm` (3.2 mm exists only as the
//! M3 family) and spells round sizes without a decimal (`MountingHole_3mm`,
//! never `3.0mm`), so the default call and every integer size wrote a name
//! no stock KiCad resolves.

use super::mounting_hole_tests::{blank_board, ctx_with_ipc, result_text};
use super::*;

#[test]
fn shipped_drills_get_the_library_spelling() {
    for (drill, expected) in [
        (3.2, "MountingHole:MountingHole_3.2mm_M3"),
        (3.0, "MountingHole:MountingHole_3mm"),
        (4.0, "MountingHole:MountingHole_4mm"),
        (2.7, "MountingHole:MountingHole_2.7mm"),
        (4.3, "MountingHole:MountingHole_4.3mm_M4"),
        (8.4, "MountingHole:MountingHole_8.4mm_M8"),
    ] {
        assert_eq!(
            mounting_hole_lib_id(drill).as_deref(),
            Some(expected),
            "{drill}"
        );
    }
}

#[test]
fn an_unshipped_drill_has_no_name() {
    for drill in [3.3, 3.45, 0.0, -1.0, 10.0, f64::NAN] {
        assert_eq!(mounting_hole_lib_id(drill), None, "{drill}");
    }
}

/// The table is a copy of what KiCad ships; the installed library is the
/// truth. Skips silently on a machine without KiCad, like the other
/// installed-library conformance checks.
#[test]
fn every_shipped_name_exists_in_the_installed_library() {
    let Some(pretty) = crate::kicad_install::share_roots()
        .into_iter()
        .map(|root| root.join("footprints").join("MountingHole.pretty"))
        .find(|dir| dir.is_dir())
    else {
        eprintln!("no installed KiCad footprint library found; skipping");
        return;
    };
    let mut missing = Vec::new();
    for (_, name) in MOUNTING_HOLE_NAMES {
        if !pretty.join(format!("{name}.kicad_mod")).is_file() {
            missing.push(*name);
        }
    }
    assert!(
        missing.is_empty(),
        "names not shipped by the installed KiCad at {}: {missing:?}",
        pretty.display()
    );
    // And the names the old formatter produced must NOT exist — otherwise
    // this fixture no longer proves the defect.
    for absent in [
        "MountingHole_3.2mm",
        "MountingHole_3.0mm",
        "MountingHole_4.0mm",
    ] {
        assert!(
            !pretty.join(format!("{absent}.kicad_mod")).is_file(),
            "{absent} exists in the installed library; the premise of #462 changed"
        );
    }
}

#[tokio::test]
async fn an_unshipped_drill_refuses_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read_to_string(&board).unwrap();

    let ctx = ctx_with_ipc(String::new());
    let res = handle_add_mounting_hole(
        &json!({
            "board": board.to_str().unwrap(),
            "x": 5.0, "y": 6.0, "drill_diameter": 3.3, "reference": "H1"
        }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(
        res.is_error,
        "3.3 mm is not a shipped hole: {:?}",
        res.content
    );
    let text = result_text(&res);
    assert!(text.contains("3.3") && text.contains("3.2"), "{text}");
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        before,
        "nothing written"
    );
}

#[test]
fn inline_file_placement_refuses_a_duplicate_reference_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let spec = MountingHoleSpec::new(3.2, "H1".to_string()).unwrap();
    let text_offset = mounting_hole_text_offset(spec.drill_diameter_mm);
    let prepared = crate::tools::pcb_components::PreparedFootprintPlacement::from_inline(
        "MountingHole".to_string(),
        vec![mounting_hole_pad(spec.drill_diameter_mm)],
        Vec::new(),
        copperpour_ipc::IpcFieldPlacement {
            reference_at: Some((0.0, text_offset, 0.0)),
            value_at: Some((0.0, -text_offset, 0.0)),
        },
        format_npth_footprint(5.0, 6.0, &spec),
    );

    let observed = insert_mounting_hole_file(&board, &spec, &prepared).unwrap();
    assert_eq!(observed, spec.lib_id);
    let before = std::fs::read_to_string(&board).unwrap();

    let refusal = insert_mounting_hole_file(&board, &spec, &prepared).unwrap_err();
    assert!(refusal.is_error);
    let text = result_text(&refusal);
    assert!(text.contains("reference 'H1' already exists"), "{text}");
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        before,
        "duplicate-reference refusal must leave the board byte-identical"
    );
}

/// #418: a save between the write and its readback is not a failure to
/// add the hole. The board was replaced, so the outcome is uncertain.
#[test]
fn inline_file_placement_reports_a_readback_mismatch_as_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let spec = MountingHoleSpec::new(3.2, "H1".to_string()).unwrap();
    let text_offset = mounting_hole_text_offset(spec.drill_diameter_mm);
    let prepared = crate::tools::pcb_components::PreparedFootprintPlacement::from_inline(
        "MountingHole".to_string(),
        vec![mounting_hole_pad(spec.drill_diameter_mm)],
        Vec::new(),
        copperpour_ipc::IpcFieldPlacement {
            reference_at: Some((0.0, text_offset, 0.0)),
            value_at: Some((0.0, -text_offset, 0.0)),
        },
        format_npth_footprint(5.0, 6.0, &spec),
    );
    let before = std::fs::read_to_string(&board).unwrap();
    copperpour_sexp::writer::test_hooks::save_after_replace(&board, before.clone());

    let result = insert_mounting_hole_file(&board, &spec, &prepared).unwrap_err();

    assert!(!copperpour_sexp::writer::test_hooks::armed(&board));
    let body: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["error"]["operation"], "add_mounting_hole", "{body}");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

/// The default call — the one Chris's E2E made — writes the name KiCad
/// ships, and the response reports the name read back from the file.
#[tokio::test]
async fn the_default_drill_writes_a_name_stock_kicad_resolves() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());

    let ctx = ctx_with_ipc(String::new());
    let res = handle_add_mounting_hole(
        &json!({ "board": board.to_str().unwrap(), "x": 5.0, "y": 6.0, "reference": "H1" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();

    let updated = std::fs::read_to_string(&board).unwrap();
    assert!(
        updated.contains("(footprint \"MountingHole:MountingHole_3.2mm_M3\""),
        "{updated}"
    );
    assert!(
        !updated.contains("MountingHole_3.2mm\""),
        "the old name must be gone"
    );
    assert_eq!(
        parsed["footprint"],
        json!("MountingHole:MountingHole_3.2mm_M3")
    );
    assert_eq!(parsed["drill_diameter"], json!(3.2));

    // Which geometry landed depends on whether this machine resolves
    // KiCad's library; either way the response must say which, and the
    // file must agree with it.
    match parsed["geometry"].as_str() {
        Some("library") => {
            assert!(
                updated.contains("fp_circle"),
                "library footprint carries its circles: {updated}"
            );
            assert!(parsed["geometry_note"].is_null());
        }
        Some("inline") => {
            assert!(
                updated.contains("(size 3.2 3.2)"),
                "no annulus, like KiCad's: {updated}"
            );
            assert!(
                parsed["geometry_note"]
                    .as_str()
                    .unwrap()
                    .contains("not resolvable")
            );
        }
        other => panic!("geometry must be library or inline, got {other:?}"),
    }
}
