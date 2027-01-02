use super::super::{bounds, check_contours, check_primitives};
use super::*;

/// A chamfered plate OpenSCAD exported: LINE entities and no HEADER, so no
/// unit (`dxf_outline/README.md`).
const PLATE: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/dxf_outline/plate_openscad.dxf");

/// A board KiCad plotted in millimetres, on layers Edge.Cuts and F.Fab.
const PLOT: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/dxf_outline/edge_stitching_mm.dxf");

/// A half disc whose line stops 0.004 mm and 0.009 mm short of its arc.
const HALF_DISC: [&str; 2] = [
    "LINE 10 9.996 20 0 11 0.009 21 0",
    "ARC 10 5 20 0 40 5 50 0 51 180",
];

/// A DXF file in millimetres holding `entities`, each its type and then its
/// group codes and values, for what neither program above writes. The first
/// starts on line 15.
fn drawing(entities: &[&str]) -> String {
    format!(
        "0 SECTION 2 HEADER 9 $INSUNITS 70 4 0 ENDSEC 0 SECTION 2 ENTITIES 0 {} 0 ENDSEC 0 EOF",
        entities.join(" 0 ")
    )
    .replace(' ', "\n")
}

fn contours(entities: &[&str]) -> Vec<Vec<Primitive>> {
    parse(&drawing(entities), &json!({})).unwrap().0
}

/// The argument a refused drawing names, and why.
fn refusal(text: &str, dxf: Value) -> (String, String) {
    let fault = parse(text, &dxf).expect_err("the drawing should be refused");
    (fault.field, fault.reason)
}

fn line(start: Point, end: Point) -> Primitive {
    Primitive::Line { start, end }
}

fn arc(start: Point, mid: Point, end: Point) -> Primitive {
    Primitive::Arc { start, mid, end }
}

const MM: i64 = 1_000_000;

#[test]
fn a_polylines_bulges_are_arcs() {
    // A slot, drawn counter-clockwise: each end a half circle of radius 2. The
    // first side's bulge rises no nanometre.
    let slot = "LWPOLYLINE 90 4 70 1 10 0 20 0 42 1e-12 10 10 20 0 42 1 10 10 20 4 10 0 20 4 42 1";
    assert_eq!(
        contours(&[slot]),
        [[
            line((0, 0), (10 * MM, 0)),
            arc((10 * MM, 0), (12 * MM, -2 * MM), (10 * MM, -4 * MM)),
            line((10 * MM, -4 * MM), (0, -4 * MM)),
            arc((0, -4 * MM), (-2 * MM, -2 * MM), (0, 0)),
        ]]
    );
}

/// As drawn by a program that closes a polyline by its flag and by a last
/// vertex on its first.
#[test]
fn a_vertex_given_twice_draws_nothing() {
    let triangle = "LWPOLYLINE 70 1 10 0 20 0 10 10 20 0 10 10 20 4";
    assert_eq!(
        contours(&[&format!("{triangle} 10 0 20 0")]),
        contours(&[triangle])
    );
}

#[test]
fn an_arc_of_a_whole_turn_is_a_circle() {
    assert_eq!(
        contours(&["ARC 10 5 20 0 40 2 50 0 51 360"]),
        contours(&["CIRCLE 10 5 20 0 40 2"])
    );
}

/// An extrusion direction of -z turns the entity's x axis round.
#[test]
fn an_entity_drawn_from_below_is_put_back() {
    assert_eq!(
        contours(&["ARC 10 -5 20 0 40 2 50 0 51 180 230 -1"]),
        [[arc((3 * MM, 0), (5 * MM, -2 * MM), (7 * MM, 0))]]
    );
}

#[test]
fn a_drawing_without_units_takes_the_callers_and_lands_at_the_origin() {
    let dxf = json!({ "path": "plate.dxf", "units": "cm", "origin": { "x": 100, "y": 500 } });
    let (contours, source) = parse(PLATE, &dxf).unwrap();
    let sides: Vec<usize> = contours.iter().map(Vec::len).collect();
    assert_eq!(sides, [8, 4]);
    assert_eq!(
        bounds(&contours),
        (100e6, 100e6, 700e6, 500e6),
        "60 by 40 cm, above the origin"
    );
    assert_eq!(source.report["units"], "cm");

    let unitless = PLOT.replacen("$INSUNITS\n  70\n4\n", "$INSUNITS\n  70\n0\n", 1);
    assert_ne!(unitless, PLOT);
    let (_, source) = parse(&unitless, &json!({ "units": "mm" })).unwrap();
    assert_eq!(source.report["units"], "mm");

    let dxf = json!({ "units": "mm", "origin": { "x": 3000, "y": 0 } });
    let (field, reason) = refusal(PLATE, dxf);
    assert_eq!(field, "dxf.origin.x");
    assert!(reason.contains("beyond the ±2147.483637 mm"), "{reason}");
}

#[test]
fn each_insunits_read_has_its_name_and_length() {
    for (code, name, nm) in [
        (1, "in", 25_400_000),
        (2, "ft", 304_800_000),
        (4, "mm", MM),
        (5, "cm", 10 * MM),
        (6, "m", 1000 * MM),
        (9, "mils", 25_400),
        (13, "um", 1_000),
    ] {
        let text = drawing(&["LINE 10 0 20 0 11 1 21 0"]);
        let text = text.replacen("70\n4", &format!("70\n{code}"), 1);
        let (contours, source) = parse(&text, &json!({ "join_tolerance_mm": 0 })).unwrap();
        assert_eq!(contours, [[line((0, 0), (nm, 0))]], "{name}");
        assert_eq!(source.report["units"], name);
    }
}

#[test]
fn a_unit_not_given_contradicted_or_not_read_is_refused() {
    let (field, reason) = refusal(PLATE, json!({}));
    assert_eq!(field, "dxf.units");
    assert!(reason.contains("gives no unit"), "{reason}");

    let (field, reason) = refusal(PLOT, json!({ "units": "in" }));
    assert_eq!(field, "dxf.units");
    assert!(reason.contains("$INSUNITS says 'mm'"), "{reason}");

    let in_miles = PLOT.replacen("$INSUNITS\n  70\n4\n", "$INSUNITS\n  70\n3\n", 1);
    let (field, reason) = refusal(&in_miles, json!({ "units": "mm" }));
    assert_eq!(field, "dxf.path");
    assert!(
        reason.contains("$INSUNITS is 3, and only in, ft, mm, cm, m, mils, um are read"),
        "{reason}"
    );
}

#[test]
fn other_entities_are_refused_by_type_and_count() {
    let text = drawing(&[
        "SPLINE 8 CUT",
        "ELLIPSE 8 CUT",
        "SPLINE 8 CUT",
        "ARC 8 CUT 10 0 20 0 40 5 50 0 51 90 210 1 230 0",
        "LINE 8 CUT 10 0 20 0 30 0 11 9 21 0 31 5",
        "TEXT 8 NOTES",
        "CIRCLE 8 CUT 10 0 20 0 40 5",
    ]);
    let (field, reason) = refusal(&text, json!({ "layer": "CUT" }));
    assert_eq!(field, "dxf.path");
    assert!(
        reason.contains("there are others: 1 ARC, 1 ELLIPSE, 1 LINE, 2 SPLINE."),
        "{reason}"
    );
    assert!(
        reason.ends_with("the model space holds 6 on 'CUT', 1 on 'NOTES'"),
        "{reason}"
    );
}

/// A block's entity keeps its own layer, whatever layer the block is put on,
/// so a hole drawn inside one is on the layer read.
#[test]
fn a_block_that_draws_on_the_layer_is_refused_and_another_left_out() {
    let blocks = "0 SECTION 2 BLOCKS 0 BLOCK 8 0 2 PLATE 0 INSERT 8 0 2 HOLE 0 ENDBLK \
                  0 BLOCK 8 0 2 HOLE 0 CIRCLE 8 CUT 10 5 20 5 40 1 0 ENDBLK \
                  0 BLOCK 8 0 2 FRAME 0 LINE 8 0 10 0 20 0 11 9 21 0 0 ENDBLK 0 ENDSEC "
        .replace(' ', "\n");
    let with_blocks = |insert: &str| {
        let text = drawing(&["CIRCLE 8 CUT 10 5 20 5 40 5", insert]);
        text.replacen(
            "0\nSECTION\n2\nENTITIES",
            &format!("{blocks}0\nSECTION\n2\nENTITIES"),
            1,
        )
    };
    let dxf = json!({ "layer": "CUT" });
    let (field, reason) = refusal(&with_blocks("INSERT 8 0 2 PLATE 10 0 20 0"), dxf.clone());
    assert_eq!(field, "dxf.path");
    assert!(reason.contains("there are others: 1 INSERT."), "{reason}");

    let (contours, _) = parse(&with_blocks("INSERT 8 0 2 FRAME 10 0 20 0"), &dxf).unwrap();
    assert_eq!(contours.len(), 1);

    // What FRAME draws on layer 0 is on the layer it is put on.
    let on_notes = with_blocks("INSERT 8 NOTES 2 FRAME 10 0 20 0");
    let (field, _) = refusal(&on_notes, json!({ "layer": "0" }));
    assert_eq!(field, "dxf.layer");
}

#[test]
fn a_layer_the_file_lacks_is_refused_with_those_it_has() {
    let (field, reason) = refusal(PLOT, json!({ "layer": "edge.cuts" }));
    assert_eq!(field, "dxf.layer");
    assert!(
        reason.ends_with("holds nothing on it, but 17 on 'Edge.Cuts', 1 on 'F.Fab'"),
        "{reason}"
    );
}

/// A drawing sheet's frame is a closed contour too, in paper millimetres.
#[test]
fn paper_space_is_left_out_and_counted() {
    let frame = "LWPOLYLINE 67 1 70 1 10 0 20 0 10 420 20 0 10 420 20 297";
    let text = drawing(&[frame, "VIEWPORT 67 1", "CIRCLE 10 0 20 0 40 5"]);
    let (contours, source) = parse(&text, &json!({})).unwrap();
    assert_eq!(contours.len(), 1);
    assert_eq!(source.report["skipped_paper_space_count"], 2);

    let (_, reason) = refusal(&drawing(&[frame]), json!({}));
    assert!(reason.contains("model space holds no entity"), "{reason}");
}

#[test]
fn ends_within_the_tolerance_meet_on_the_arc() {
    let (contours, source) = parse(&drawing(&HALF_DISC), &json!({})).unwrap();
    let bow = arc((0, 0), (5 * MM, -5 * MM), (10 * MM, 0));
    assert_eq!(contours, [[line((10 * MM, 0), (0, 0)), bow]]);
    assert_eq!(source.report["largest_gap_closed_mm"], 0.009);
}

/// A chamfer shorter than the tolerance, each of its ends on a side's.
#[test]
fn ends_that_meet_are_joined_before_ends_that_nearly_do() {
    let (contours, source) = parse(
        &drawing(&[
            "LINE 10 0 20 0 11 9.995 21 0",
            "LINE 10 9.995 20 0 11 10 21 0.005",
            "LINE 10 10 20 0.005 11 0 21 0",
        ]),
        &json!({}),
    )
    .unwrap();
    assert_eq!(contours.iter().map(Vec::len).collect::<Vec<_>>(), [3]);
    assert_eq!(source.report["largest_gap_closed_mm"], 0.0);
}

/// The check the caller's own contours meet too, naming the entity. An arc
/// whose own ends nearly meet is no contour either.
#[test]
fn an_open_drawing_is_refused() {
    let nearly_round = ["ARC 10 0 20 0 40 5 50 0 51 359.95"];
    let refused = |entities: &[&str], tolerance_mm: f64| {
        let dxf = json!({ "join_tolerance_mm": tolerance_mm });
        let (contours, source) = parse(&drawing(entities), &dxf).unwrap();
        check_primitives(&contours).unwrap();
        let fault = check_contours(&contours, &[], &[]).expect_err("refused");
        (source.fault(fault).reason, source)
    };
    let (reason, _) = refused(&nearly_round, 0.01);
    assert!(
        reason.starts_with("the ARC at line 15: the contour does not close"),
        "{reason}"
    );
    assert!(reason.contains("0.004363 mm apart"), "{reason}");

    let (reason, source) = refused(&HALF_DISC, 0.005);
    assert!(
        reason.starts_with("the ARC at line 25: the contour does not close"),
        "{reason}"
    );
    assert!(reason.contains("0.009 mm apart"), "{reason}");

    let between_footprints = Fault::new("contours", "J1's Edge.Cuts line crosses J2's");
    assert_eq!(
        source.fault(between_footprints).reason,
        "J1's Edge.Cuts line crosses J2's"
    );
}

#[test]
fn an_end_two_others_meet_is_refused() {
    let (field, reason) = refusal(
        &drawing(&[
            "LINE 10 0 20 0 11 10 21 0",
            "LINE 10 10 20 0 11 10 21 10",
            "LINE 10 10 20 0 11 20 21 0",
        ]),
        json!({}),
    );
    assert_eq!(field, "dxf.path");
    for part in [
        "at line 15",
        "at line 25",
        "at line 35",
        "0.01 mm of (10, 0) on the board",
    ] {
        assert!(reason.contains(part), "{part}: {reason}");
    }
}

#[test]
fn a_file_that_is_no_whole_ascii_dxf_is_refused() {
    let (cut_short, _) = PLOT.rsplit_once("EOF").unwrap();
    for (text, expected) in [
        (
            "AutoCAD Binary DXF\r\n\u{1a}\0",
            "line 1 holds no DXF group code",
        ),
        (cut_short, "before its EOF record"),
        (
            &drawing(&["CIRCLE 10 0 20 0"]),
            "the CIRCLE at line 15 has no group 40",
        ),
        (
            &drawing(&["CIRCLE 10 0 20 0 40 r"]),
            "holds 'r' where group 40 takes a number",
        ),
        (
            &drawing(&["LWPOLYLINE 70 1 10 0 20 0"]),
            "fewer than two vertices",
        ),
        (
            &drawing(&["LWPOLYLINE 70 1 10 0 20 5 10 10 10 10 20 15"]),
            "the LWPOLYLINE at line 15 has a vertex without a group 20",
        ),
        (
            &drawing(&["CIRCLE 10 3000 20 0 40 5"]),
            "the CIRCLE at line 15 does not fit",
        ),
    ] {
        let (field, reason) = refusal(text, json!({}));
        assert_eq!(field, "dxf.path");
        assert!(reason.contains(expected), "{reason}");
    }
}

#[test]
fn a_comment_is_no_entity() {
    let text = drawing(&["CIRCLE 10 0 20 0 40 5"]);
    let commented = text.replacen("ENTITIES\n", "ENTITIES\n999\nmade by hand\n", 1);
    assert_eq!(
        parse(&commented, &json!({})).unwrap().0,
        parse(&text, &json!({})).unwrap().0
    );
}
