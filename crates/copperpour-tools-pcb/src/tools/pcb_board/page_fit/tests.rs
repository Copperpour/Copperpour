use super::*;
use crate::test_support::{core_fixture, served_tool};
use copperpour_sexp::bounds::{ItemBox, ItemClass};
use std::{fs, path::PathBuf};

const TOOL: &str = "check_board_page_fit";

fn board_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../copperpour-sexp/tests/fixtures")
        .join(name)
}

async fn check(board: &Path) -> Value {
    let before = fs::read(board).unwrap();
    let (error, body, captured) = served_tool(TOOL, json!({"board": board})).await;
    assert!(!error, "{body}");
    assert_eq!(captured, 0);
    assert_eq!(fs::read(board).unwrap(), before);
    assert_eq!(body["sources"]["bounds"], "saved_board");
    assert_eq!(body["sources"]["paper"], "saved_board");
    assert_eq!(body["sources"]["outline"], "saved_board");
    assert_eq!(body["source_evidence"]["board_state"], "saved_board");
    assert_eq!(
        body["source_evidence"]["excludes_unsaved_editor_state"],
        true
    );
    body
}

#[tokio::test]
async fn saved_outline_and_zone_boxes_clear_the_default_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    fs::copy(core_fixture("zone_outline_kicad10.kicad_pcb"), &path).unwrap();
    // This project sets a *schematic* worksheet but leaves pcbnew's empty.
    fs::copy(
        core_fixture("drc_exclusions_issue17429.kicad_pro"),
        path.with_extension("kicad_pro"),
    )
    .unwrap();
    let result = check(&path).await;
    assert_eq!(result["paper"], "A4");
    assert_eq!(
        result["plotted_paper_mm"],
        json!({"width":297.0022,"height":210.0072})
    );
    assert_eq!(result["drawing_sheet"]["kind"], "builtin");
    assert_eq!(
        result["drawing_area"],
        json!({
            "frame_mm": [12.0,12.0,285.0022,198.0072],
            "title_block_mm": [177.0022,166.0072,285.0022,198.0072]
        })
    );
    assert_eq!(
        result["outline_bbox_mm"],
        json!([89.975, 89.975, 190.025, 160.025])
    );
    assert_eq!(
        result["measured_item_counts"],
        json!({"shapes":4,"zones":3})
    );
    assert_eq!(result["findings"], json!([]));
    assert_eq!(result["coverage_complete"], true);
    assert_eq!(result["fits"], true);
    assert!(result["suggestion"].is_null());

    fs::copy(
        core_fixture("page_fit_custom_marked.kicad_wks"),
        path.with_extension("kicad_pro"),
    )
    .unwrap();
    let bad_project = check(&path).await;
    assert_eq!(
        bad_project["drawing_area_unavailable"],
        "unreadable_project"
    );
    assert!(bad_project["fits"].is_null());
}

#[tokio::test]
async fn a_non_file_project_does_not_authorize_the_default_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    fs::copy(core_fixture("zone_outline_kicad10.kicad_pcb"), &board).unwrap();
    let project = board.with_extension("kicad_pro");
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path(), &project).unwrap();
    #[cfg(not(unix))]
    fs::create_dir(&project).unwrap();
    let result = check(&board).await;
    assert_eq!(
        result["drawing_area_unavailable"],
        "unresolved_project_path"
    );
    assert!(result["fits"].is_null());
    assert!(result["suggestion"].is_null());
}

#[tokio::test]
async fn frame_overflow_includes_the_stroke_and_recentres_on_current_landscape() {
    let result = check(&board_fixture("title_block/board.kicad_pcb")).await;
    assert_eq!(result["drawing_sheet"], json!({"kind":"builtin"}));
    assert_eq!(result["fits"], false);
    assert_eq!(
        result["findings"],
        json!([
            {"kind":"Edge.Cuts","uuid":null,"bbox_mm":[-0.05,-0.05,20.05,10.05],
             "outside_frame":true,"intrudes_title_block":false},
            {"kind":"shapes","uuid":"7a6485fd-51ec-482c-8bdc-174b7ca14655",
             "bbox_mm":[-0.05,-0.05,20.05,10.05],"outside_frame":true,"intrudes_title_block":false}
        ])
    );
    assert_eq!(
        result["suggestion"],
        json!({
            "paper":"A4","portrait":false,"clearance_mm":5.0,
            "translation_mm":{"x":139.0,"y":100.0}
        })
    );
}

#[test]
fn worksheet_path_expands_only_the_project_directory() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("board.kicad_pro");
    let local = dir.path().join("local.kicad_wks");
    fs::copy(core_fixture("page_fit_custom_marked.kicad_wks"), &local).unwrap();
    assert_eq!(
        worksheet_path(&project, "${KIPRJMOD}/local.kicad_wks").unwrap(),
        local
    );
    // A literal file with a variable in its name is not the selected worksheet.
    fs::copy(&local, dir.path().join("${STYLE}.kicad_wks")).unwrap();
    assert_eq!(
        worksheet_path(&project, "${STYLE}.kicad_wks"),
        Err("unresolved_worksheet_path")
    );
}

fn project(dir: &Path, board: &Path) -> PathBuf {
    let path = dir.join("interf_u.kicad_pcb");
    fs::copy(board, &path).unwrap();
    fs::copy(
        core_fixture("interf_u.kicad_pro"),
        path.with_extension("kicad_pro"),
    )
    .unwrap();
    path
}

#[tokio::test]
async fn pcbnew_sheet_changes_the_verdict_and_the_centred_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let board = project(dir.path(), &core_fixture("zone_outline_kicad10.kicad_pcb"));
    let missing = check(&board).await;
    assert_eq!(
        missing["drawing_area_unavailable"],
        "unresolved_worksheet_path"
    );
    assert!(missing["fits"].is_null());
    let path = dir.path().join("pagelayout_logo.kicad_wks");
    tempfile::NamedTempFile::new_in(dir.path())
        .unwrap()
        .persist(&path)
        .unwrap();
    let invalid = check(&board).await;
    assert_eq!(invalid["drawing_area_unavailable"], "invalid_worksheet");
    assert!(invalid["fits"].is_null());
    fs::copy(core_fixture("page_fit_custom_marked.kicad_wks"), &path).unwrap();
    let result = check(&board).await;
    assert_eq!(result["drawing_sheet"]["kind"], "custom");
    assert_eq!(
        result["drawing_area"],
        json!({
            "frame_mm":[17.0,17.0,280.0022,193.0072],
            "title_block_mm":[132.0022,155.0072,280.0022,193.0072]
        })
    );
    assert_eq!(result["fits"], false);
    assert_eq!(
        result["findings"],
        json!([
            {"kind":"Edge.Cuts","uuid":null,"bbox_mm":[89.975,89.975,190.025,160.025],
             "outside_frame":false,"intrudes_title_block":true},
            {"kind":"shapes","uuid":"8391122d-c11d-4d72-a5c8-f6e558176278",
             "bbox_mm":[189.975,89.975,190.025,160.025],"outside_frame":false,"intrudes_title_block":true},
            {"kind":"shapes","uuid":"d3df5c31-bce5-42de-ad6e-a2d76b1192ab",
             "bbox_mm":[89.975,159.975,190.025,160.025],"outside_frame":false,"intrudes_title_block":true}
        ])
    );
    assert_eq!(result["suggestion"]["paper"], "A4");
    assert_eq!(
        result["suggestion"]["translation_mm"],
        json!({"x":9.0,"y":-20.0})
    );
}

#[tokio::test]
async fn unmarked_title_does_not_hide_known_frame_overflow_or_authorize_a_move() {
    for (input, fits) in [
        (core_fixture("zone_outline_kicad10.kicad_pcb"), Value::Null),
        (board_fixture("title_block/board.kicad_pcb"), json!(false)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = project(dir.path(), &input);
        fs::copy(
            core_fixture("page_fit_custom_unmarked.kicad_wks"),
            dir.path().join("pagelayout_logo.kicad_wks"),
        )
        .unwrap();
        let result = check(&board).await;
        assert_eq!(
            result["drawing_area_unavailable"],
            "unrecognized_title_block"
        );
        assert_eq!(
            result["drawing_area"]["frame_mm"],
            json!([17.0, 17.0, 280.0022, 193.0072])
        );
        assert!(result["drawing_area"]["title_block_mm"].is_null());
        assert_eq!(result["coverage_complete"], false);
        assert_eq!(result["fits"], fits);
        assert!(result["suggestion"].is_null());
        if fits == false {
            assert_eq!(result["findings"][0]["outside_frame"], true);
            assert!(result["findings"][0]["intrudes_title_block"].is_null());
        }
    }
}

#[tokio::test]
async fn missing_text_extents_leave_findings_but_not_a_verified_move() {
    let result = check(&core_fixture("board_outline_kicad10.kicad_pcb")).await;
    assert_eq!(
        result["unmeasured_item_counts"],
        json!({"text":2,"footprint_text":1})
    );
    assert_eq!(result["coverage_complete"], false);
    assert_eq!(result["fits"], false);
    // At x or y = 3 mm even the bottom and right lines cross the inset.
    // Only the bottom-right arc clears both sides of the frame.
    let findings = result["findings"].as_array().unwrap();
    assert_eq!(findings[0]["kind"], "Edge.Cuts");
    assert!(findings.iter().all(|f| f["outside_frame"] == true));
    assert_eq!(
        findings[1..].iter().map(|f| &f["uuid"]).collect::<Vec<_>>(),
        [
            "80edbc7e-cfe2-4a25-8a20-50f6482b355a",
            "d65cb623-1a39-4ce1-b085-f6d28c25ed89",
            "5c5a0563-f438-47a3-b716-ae29a96ff9cb",
            "cb0492d0-0236-402c-8517-3004c6fffded",
            "9381393c-54d8-41c0-996d-bbd7bff0976a",
            "fcda717d-f245-4248-9001-6b9aaa541cab",
            "844e3a41-ac63-45da-ae74-5da2309a8ae2"
        ]
    );
    assert!(result["suggestion"].is_null());

    let result = check(&board_fixture(
        "footprint_outline_kicad10/rounded_rect.kicad_pcb",
    ))
    .await;
    assert_eq!(
        result["outline_bbox_mm"],
        json!([84.975, 79.975, 115.025, 120.025])
    );
    assert_eq!(
        result["unmeasured_item_counts"],
        json!({"footprint_text":2})
    );
    assert!(result["fits"].is_null());
}

#[tokio::test]
async fn a_rotated_footprint_can_own_both_the_outline_and_an_overhanging_box() {
    let result = check(&board_fixture(
        "footprint_outline_kicad10/mech1_rotated.kicad_pcb",
    ))
    .await;
    assert_eq!(
        result["outline_bbox_mm"],
        json!([15.451298, 22.771806, 184.548702, 177.228194])
    );
    assert_eq!(result["fits"], false);
    let findings = result["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["kind"], "Edge.Cuts");
    assert_eq!(findings[1]["kind"], "footprints");
    assert_eq!(findings[1]["uuid"], "e3278f5f-8779-43f2-86ef-271393477adb");
    assert!(findings.iter().all(|f| f["intrudes_title_block"] == true));
}

#[tokio::test]
async fn connector_edges_complete_the_antenna_outline() {
    // The FPC's local y=0 is above both ends of the board's open neck at y=69.058195.
    let result = check(&board_fixture("RoyalBlue54L-NFC-Antenna.kicad_pcb")).await;
    // 21 board shapes plus four lines and two arcs on J1's Cmts.User layer.
    assert_eq!(result["measured_item_counts"]["shapes"], 27);
    assert_eq!(result["unmeasured_item_counts"]["footprint_annotations"], 1);
    assert_eq!(result["unmeasured_item_counts"]["footprint_text"], 2);
    assert_eq!(
        result["outline_bbox_mm"],
        json!([139.92471, 66.535695, 162.97471, 127.133195])
    );
}

#[tokio::test]
async fn turned_polygon_cutouts_do_not_erase_the_board_outline() {
    let result = check(&core_fixture(
        "specctra_outline_turned_footprints.kicad_pcb",
    ))
    .await;
    assert_eq!(
        result["outline_bbox_mm"],
        json!([79.975, 29.975, 130.025, 70.025])
    );
}

#[test]
fn annotation_text_boxes_have_their_own_board_coordinates() {
    let path = core_fixture("issue_240.kicad_pcb");
    let tree = parse_sexp(&fs::read_to_string(path).unwrap()).unwrap();
    let bounds = board_page_bounds(&tree);
    // U1 at (125, 95) carries "Main port" and "Gage reference" on Cmts.User.
    let boxes: Vec<_> = bounds
        .items
        .iter()
        .filter(|i| i.class == ItemClass::TextBox)
        .map(|i| coords(i.bbox))
        .collect();
    assert_eq!(
        boxes,
        [[129.0, 99.67, 130.5, 101.58], [123.5, 100.8, 129.0, 105.5]]
    );

    // Exercise layer selection on the same decoded geometry. KiCad's plotter
    // skips private graphics before it plots either tables or text boxes.
    let sensor = tree.find_all("footprint")[1];
    let layer = sensor.find("fp_text_box").unwrap().find("layer").unwrap();
    let mut nodes = sensor.children().unwrap().to_vec();
    // Put the fields and ordinary user text on that same layer.
    for node in &mut nodes {
        if !matches!(node.head(), Some("property" | "fp_text")) {
            continue;
        }
        if let SexpNode::List(parts) = node {
            let old = parts
                .iter_mut()
                .find(|p| p.head() == Some("layer"))
                .unwrap();
            *old = layer.clone();
        }
    }
    // Older KiCad saves also have non-drawing properties without a position.
    nodes.push(SexpNode::List(vec![
        SexpNode::Atom("property".into()),
        SexpNode::Str("ki_keywords".into()),
        SexpNode::Str("sensor".into()),
    ]));
    nodes.push(SexpNode::List(vec![
        SexpNode::Atom("table".into()),
        layer.clone(),
    ]));
    let measure = |nodes| board_page_bounds(&SexpNode::List(vec![SexpNode::List(nodes)]));
    let public = measure(nodes.clone());
    assert_eq!(public.not_measured["footprint_text"], 3);
    assert_eq!(public.not_measured["footprint_annotations"], 1);
    assert_eq!(public.measured()["text_boxes"], 2);
    let mut unplaced = nodes.clone();
    unplaced.retain(|node| node.head() != Some("at"));
    let skipped = measure(unplaced);
    assert_eq!(skipped.skipped, 1);
    assert!(skipped.items.is_empty());
    nodes.push(SexpNode::List(vec![
        SexpNode::Atom("private_layers".into()),
        SexpNode::Str("Cmts.User".into()),
    ]));
    let private = measure(nodes);
    assert!(!private.not_measured.contains_key("footprint_annotations"));
    assert!(!private.measured().contains_key("text_boxes"));
    // Only Reference and Value retain their own visibility on a private layer.
    assert_eq!(private.not_measured["footprint_text"], 2);
}

#[test]
fn legacy_page_and_unmeasured_board_items_are_independent_gaps() {
    // KiCad 5.1.12 demos/video/video.kicad_pcb:12 stores page A3, not paper.
    let legacy = SexpNode::List(vec![SexpNode::List(vec![
        SexpNode::Atom("page".into()),
        SexpNode::Atom("A3".into()),
    ])]);
    let result = saved_report(&legacy, Path::new("video.kicad_pcb"));
    assert_eq!(result["paper"], "A3");
    assert_eq!(result["drawing_sheet"]["kind"], "unresolved");
    assert_eq!(result["drawing_area_unavailable"], "legacy_page");
    assert!(result["plotted_paper_mm"].is_null());

    let path = core_fixture("zone_outline_kicad10.kicad_pcb");
    let board = parse_sexp(&fs::read_to_string(path).unwrap()).unwrap();
    for (tag, key) in [("module", "legacy_modules"), ("point", "reference_points")] {
        let mut nodes = board.children().unwrap().to_vec();
        nodes.push(SexpNode::List(vec![SexpNode::Atom(tag.into())]));
        let tree = SexpNode::List(nodes);
        let result = report(&tree, Ok(None), &board_page_bounds(&tree));
        assert_eq!(result["unmeasured_item_counts"], json!({(key):1}));
        assert!(result["fits"].is_null());
    }
}

#[tokio::test]
async fn no_outline_is_not_a_pass() {
    // The closed F.SilkS polygon is a measured item, not an outline.
    let result = check(&core_fixture(
        "board_polygon_closing_kicad10/board_polygon_closing_kicad10.kicad_pcb",
    ))
    .await;
    assert_eq!(result["measured_item_counts"]["shapes"], 1);
    assert!(result["outline_bbox_mm"].is_null());
    assert_eq!(result["coverage_complete"], false);
    assert!(result["fits"].is_null());
    let portrait = check(&core_fixture("issue_257_page_A3_portrait.kicad_pcb")).await;
    assert_eq!(portrait["paper"], "A3");
    assert_eq!(
        portrait["drawing_area"]["frame_mm"],
        json!([12.0, 12.0, 285.0022, 407.989])
    );
}

#[test]
fn user_dimensions_are_not_a_named_paper_orientation() {
    let default = paper_size(&SexpNode::List(Vec::new())).unwrap();
    assert_eq!((round6(default.0), round6(default.1)), (297.0022, 210.0072));
    // Decoded paper arguments from PAGE_INFO::Format (KiCad 10.0.8,
    // common/page_info.cpp:238-255). No board file is needed for this branch.
    let dimensions = |name: &str, args: &[&str]| {
        let mut fields = vec![SexpNode::Atom("paper".into()), SexpNode::Str(name.into())];
        fields.extend(args.iter().map(|arg| SexpNode::Atom((*arg).into())));
        paper_size(&SexpNode::List(vec![SexpNode::List(fields)]))
    };
    let (w, h) = dimensions("User", &["310", "200"]).unwrap();
    assert_eq!((round6(w), round6(h)), (310.007, 199.9996));
    assert_eq!(dimensions("A4", &["310", "200"]), Err("invalid_paper_size"));
    assert_eq!(dimensions("A4", &["sideways"]), Err("invalid_paper_size"));
}

#[test]
fn incomplete_worksheet_geometry_cannot_supply_a_verified_area() {
    let path = core_fixture("page_fit_custom_marked.kicad_wks");
    let sheet = parse_sexp(&fs::read_to_string(path).unwrap()).unwrap();
    // On a narrow page the marked title extends past the frame's left edge.
    assert_eq!(
        DrawingArea::custom((170.0, 210.0), &sheet).unwrap_err(),
        "invalid_worksheet_geometry"
    );
    let a4 = (297.0, 210.0);
    let mut nodes = sheet.children().unwrap().to_vec();
    // Collapse the marked rectangle along just one axis at a time.
    for axis in [1, 2] {
        let mut copy = nodes.clone();
        let title = copy
            .iter_mut()
            .find(|n| n.find("comment").is_some())
            .unwrap();
        let start = title.find("start").unwrap().get(axis).unwrap().clone();
        if let SexpNode::List(parts) = title
            && let Some(SexpNode::List(end)) = parts.iter_mut().find(|n| n.head() == Some("end"))
        {
            end[axis] = start;
        }
        let collapsed = SexpNode::List(copy);
        assert!(DrawingArea::custom(a4, &collapsed).is_err());
        assert_eq!(DrawingArea::custom_rectangles(a4, &collapsed).1, None);
    }
    nodes.retain(|n| n.head() != Some("setup"));
    assert_eq!(
        DrawingArea::custom_rectangles(a4, &SexpNode::List(nodes)),
        (None, None)
    );
}

#[test]
fn a_marked_title_still_proves_intrusion_without_a_known_frame() {
    let path = core_fixture("page_fit_custom_marked.kicad_wks");
    let sheet = parse_sexp(&fs::read_to_string(path).unwrap()).unwrap();
    let mut nodes = sheet.children().unwrap().to_vec();
    nodes.retain(|node| node.find("repeat").is_none());
    let title_only = SexpNode::List(nodes);
    let path = core_fixture("zone_outline_kicad10.kicad_pcb");
    let board = parse_sexp(&fs::read_to_string(path).unwrap()).unwrap();
    let result = report(&board, Ok(Some(&title_only)), &board_page_bounds(&board));
    assert_eq!(result["drawing_area_unavailable"], "unrecognized_frame");
    assert_eq!(result["fits"], false);
    assert!(result["findings"][0]["outside_frame"].is_null());
    assert_eq!(result["findings"][0]["intrudes_title_block"], true);
    assert!(result["suggestion"].is_null());
}

#[test]
fn a_skipped_box_alone_prevents_a_move() {
    let path = board_fixture("title_block/board.kicad_pcb");
    let board = parse_sexp(&fs::read_to_string(path).unwrap()).unwrap();
    let mut bounds = board_page_bounds(&board);
    bounds.skipped = 1;
    let result = report(&board, Ok(None), &bounds);
    assert_eq!(result["fits"], false);
    assert_eq!(result["skipped_item_count"], 1);
    assert_eq!(result["coverage_complete"], false);
    assert!(result["suggestion"].is_null());
}

#[test]
fn touching_the_frame_or_title_is_allowed_but_crossing_any_side_is_not() {
    let a4 = DrawingArea::builtin((297.0, 210.0)).unwrap();
    assert!(inside((12.0, 12.0, 285.0022, 198.0072), a4.frame));
    for bbox in [
        (11.9, 13.0, 14.0, 14.0),
        (13.0, 11.9, 14.0, 14.0),
        (280.0, 13.0, 285.1, 14.0),
        (13.0, 195.0, 14.0, 198.1),
    ] {
        assert!(!inside(bbox, a4.frame));
    }
    for bbox in [
        (170.0, 170.0, 177.0022, 180.0),
        (180.0, 160.0, 190.0, 166.0072),
        (285.0022, 170.0, 290.0, 180.0),
        (180.0, 198.0072, 190.0, 199.0),
    ] {
        assert!(!overlaps(bbox, a4.title_block));
    }
}

#[test]
fn individual_boxes_can_clear_the_title_even_when_their_union_does_not() {
    let outline = (20.0, 20.0, 130.0, 130.0);
    let title = Some((140.0, 140.0, 180.0, 180.0));
    let mut bounds = BoardItemBounds::default();
    for bbox in [(135.0, 150.0, 140.0, 155.0), (150.0, 135.0, 155.0, 140.0)] {
        bounds.items.push(ItemBox {
            class: ItemClass::Shape,
            uuid: None,
            bbox,
        });
    }
    assert!(conflicts(Some(outline), &bounds, None, title).is_empty());
    bounds.items[1].bbox.3 = 140.01;
    let hits = conflicts(Some(outline), &bounds, None, title);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["bbox_mm"], json!([150.0, 135.0, 155.0, 140.01]));
    assert!(hits[0]["outside_frame"].is_null());
    assert_eq!(hits[0]["intrudes_title_block"], true);
}

#[test]
fn reporter_boards_match_kicad_before_and_after_move_exactly() {
    // KiCad 10.0.8 Python boxes in mm, #262 issuecomment-7814591129.
    let a4 = plotted_size((297.0, 210.0)).unwrap();
    let a3 = plotted_size((420.0, 297.0)).unwrap();
    let clear = |size, bbox| {
        let area = DrawingArea::builtin(size).unwrap();
        inside(bbox, area.frame) && !overlaps(bbox, area.title_block)
    };
    // A ends left of the title; B is well above it.
    assert!(clear(a3, (135.775, 33.40175, 290.925, 279.225)));
    assert!(clear(a4, (67.975, 39.975, 154.025, 74.525)));
    let c = (35.575, 36.725, 264.425, 204.425);
    let d = (84.975, 62.92175, 336.44825, 259.06);
    let frame = DrawingArea::builtin(a4).unwrap().frame;
    assert!(inside((49.975, 49.975, 250.025, 190.025), frame));
    assert!(!inside(c, frame));
    // The PCB handler must use the overhangs, not just the outline, for the move.
    let board =
        parse_sexp(&fs::read_to_string(core_fixture("zone_outline_kicad10.kicad_pcb")).unwrap())
            .unwrap();
    let mut bounds = board_page_bounds(&board);
    bounds.items.push(ItemBox {
        class: ItemClass::Footprint,
        uuid: None,
        bbox: c,
    });
    let result = report(&board, Ok(None), &bounds);
    assert_eq!(
        result["measured_items_bbox_mm"],
        json!([35.575, 36.725, 264.425, 204.425])
    );
    assert_eq!(
        result["suggestion"]["translation_mm"],
        json!({"x":60.0,"y":28.0})
    );
    for (paper, items, dx, dy, after) in [
        (a4, c, 60.0, 28.0, (95.575, 64.725, 324.425, 232.425)),
        (a3, d, -1.0, -12.0, (83.975, 50.92175, 335.44825, 247.06)),
    ] {
        assert!(overlaps(
            items,
            DrawingArea::builtin(paper).unwrap().title_block
        ));
        let result = suggest(paper, DrawingArea::builtin, items).unwrap();
        assert_eq!(result["paper"], "A3");
        assert_eq!(result["translation_mm"], json!({"x":dx,"y":dy}));
        assert!(clear(a3, after));
    }
}

#[test]
fn landscape_search_checks_both_dimensions_and_clearance_after_rounding() {
    let small = (0.0, 0.0, 10.0, 10.0);
    for size in [(310.0, 200.0), (290.0, 220.0)] {
        assert_eq!(
            suggest(size, DrawingArea::builtin, small).unwrap()["paper"],
            "A3"
        );
    }
    let a4 = plotted_size((297.0, 210.0)).unwrap();
    // Frame alone: x=16..282 after rounding, with only 3.0022 mm on the right.
    assert_eq!(
        suggest(a4, DrawingArea::builtin, (0.0, 0.0, 266.0, 20.0)).unwrap()["paper"],
        "A3"
    );
    // Centred exactly the bottom would be 161.0036. Rounded to +49 mm
    // it is 161.2, less than 5 mm above the title block.
    let near = (0.0, 0.2, 200.0, 112.2);
    assert_eq!(
        suggest(a4, DrawingArea::builtin, near).unwrap()["paper"],
        "A3"
    );
    assert!(suggest(a4, DrawingArea::builtin, (0.0, 0.0, 1200.0, 20.0)).is_none());
}

#[test]
fn landscape_search_recomputes_project_geometry_for_each_size() {
    let custom =
        parse_sexp(&fs::read_to_string(core_fixture("page_fit_custom_marked.kicad_wks")).unwrap())
            .unwrap();
    // 110 mm tall fits centred on default A4. On the custom sheet its
    // bottom reaches y=160, inside the title.
    let board =
        parse_sexp(&fs::read_to_string(core_fixture("zone_outline_kicad10.kicad_pcb")).unwrap())
            .unwrap();
    let mut bounds = board_page_bounds(&board);
    bounds.items.push(ItemBox {
        class: ItemClass::Footprint,
        uuid: None,
        bbox: (0.0, 60.0, 200.0, 170.0),
    });
    let result = report(&board, Ok(Some(&custom)), &bounds);
    assert_eq!(result["suggestion"]["paper"], "A3");
    assert_eq!(
        result["suggestion"]["translation_mm"],
        json!({"x":110.0,"y":34.0})
    );
}

#[test]
fn a_tall_portrait_title_can_rule_out_just_the_first_landscape_size() {
    let tall_title = |(w, h): Size| {
        let mut area = DrawingArea::builtin((w, h))?;
        area.title_block = (w - 52.0, h - 147.0, w - 12.0, h - 12.0);
        (area.title_block.1 >= area.frame.1)
            .then_some(area)
            .ok_or("invalid_worksheet_geometry")
    };
    let portrait = plotted_size((148.0, 210.0)).unwrap();
    assert!(tall_title(portrait).is_ok());
    let result = suggest(portrait, tall_title, (0.0, 0.0, 20.0, 140.0)).unwrap();
    assert_eq!(result["paper"], "A4");
}
