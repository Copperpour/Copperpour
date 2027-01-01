//! A footprint's zones and `(point …)`s in the closed board file (#1754):
//! KiCad 10 writes them in board coordinates, so they go where the footprint
//! goes; since board version 20260616 only a zone's fills are. A flip takes
//! the points along, on a KiCad 10 board to the other side's layer (#1763).

use super::library_ipc::library_fixture;
use super::*;
use copperpour_sexp::SexpNode;

const BEFORE: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/closed_board_footprint_zones/before.kicad_pcb"
);
const AFTER: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/closed_board_footprint_zones/after.kicad_pcb"
);
const PLACED: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/closed_board_footprint_zones/placed.kicad_pcb"
);
const FLIPPED: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/closed_board_footprint_zones/flipped.kicad_pcb"
);
const RULE_AREAS_10: &str = include_str!(
    "../../../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas_kicad10.kicad_pcb"
);
const RULE_AREAS_10_99: &str = include_str!(
    "../../../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas.kicad_pcb"
);
const POINTS_10_99: &str = include_str!(
    "../../../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/pic_programmer.kicad_pcb"
);

/// What a footprint holds under one clause: its coordinates in file order.
type Coordinates = Vec<(f64, f64)>;

#[derive(Debug, Clone, PartialEq)]
struct Children {
    placement: (f64, f64, f64),
    outlines: Coordinates,
    fills: Coordinates,
    points: Coordinates,
    point_layers: Vec<String>,
}

fn coordinates(node: &SexpNode, out: &mut Coordinates) {
    if matches!(node.head(), Some("xy" | "start" | "mid" | "end" | "at")) {
        out.push((node.get_f64(1).unwrap(), node.get_f64(2).unwrap()));
        return;
    }
    for child in node.children().unwrap_or_default() {
        coordinates(child, out);
    }
}

fn children(board: &str, reference: &str) -> Children {
    let root = copperpour_sexp::parse_sexp(board).unwrap();
    let footprint = root
        .find_all("footprint")
        .into_iter()
        .find(|fp| copperpour_sexp::board::footprint_reference(fp).as_deref() == Some(reference))
        .unwrap_or_else(|| panic!("no footprint {reference}"));
    let mut found = Children {
        placement: copperpour_sexp::board::footprint_placement(footprint).unwrap(),
        outlines: Vec::new(),
        fills: Vec::new(),
        points: Vec::new(),
        point_layers: Vec::new(),
    };
    for zone in footprint.find_all("zone") {
        for outline in zone.find_all("polygon") {
            coordinates(outline, &mut found.outlines);
        }
        for fill in zone.find_all("filled_polygon") {
            coordinates(fill, &mut found.fills);
        }
    }
    for point in footprint.find_all("point") {
        coordinates(point, &mut found.points);
        found
            .point_layers
            .push(point.find_str("layer").unwrap().to_string());
    }
    found
}

/// Within a nanometre: KiCad rounds each turned corner to one.
fn close(a: &Coordinates, b: &Coordinates) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| (a.0 - b.0).abs() < 1.5e-6 && (a.1 - b.1).abs() < 1.5e-6)
}

fn assert_same(got: &Children, kicad: &Children, what: &str) {
    assert_eq!(got.placement, kicad.placement, "{what}: placement");
    assert_eq!(got.point_layers, kicad.point_layers, "{what}: point layer");
    for (kind, got, kicad) in [
        ("outline", &got.outlines, &kicad.outlines),
        ("fill", &got.fills, &kicad.fills),
        ("point", &got.points, &kicad.points),
    ] {
        assert!(
            close(got, kicad),
            "{what}: {kind}\n{got:?}\nKiCad\n{kicad:?}"
        );
    }
}

/// Every footprint of `BEFORE`, moved, turned or both by the tool that does
/// it, holds its rule areas, filled zone and points where KiCad 10.0.9 put
/// them for the same change (`AFTER`), on either side of the board.
#[tokio::test]
async fn zones_and_points_follow_the_footprint_as_in_kicad() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("b.kicad_pcb");
    std::fs::write(&path, BEFORE).unwrap();
    let board = path.to_string_lossy();
    let pose = |reference| children(AFTER, reference).placement;

    let mut results = Vec::new();
    for reference in ["J1", "S1"] {
        let (x, y, _) = pose(reference);
        let args = json!({ "board": board, "reference": reference, "x": x, "y": y });
        results.push(handle_move_component(&args, &test_ctx()).await.unwrap());
    }
    for reference in ["Y1", "S2"] {
        let args = json!({ "board": board, "reference": reference, "rotation": pose(reference).2 });
        results.push(handle_rotate_component(&args, &test_ctx()).await.unwrap());
    }
    let placements: Vec<_> = ["J2", "S3", "R1", "R2"]
        .map(|reference| {
            let (x, y, rotation) = pose(reference);
            json!({ "reference": reference, "x": x, "y": y, "rotation": rotation })
        })
        .to_vec();
    let args = json!({ "board": board, "placements": placements });
    results.push(
        handle_set_component_placements(&args, &test_ctx())
            .await
            .unwrap(),
    );
    for result in &results {
        assert!(!result.is_error, "{:?}", result.content);
    }

    let written = std::fs::read_to_string(&path).unwrap();
    for (reference, outlines, fills, points) in [
        ("J1", 4, 0, 0),
        ("Y1", 12, 0, 0),
        ("J2", 4, 0, 0),
        ("S1", 0, 0, 1),
        ("S2", 0, 0, 1),
        ("S3", 0, 0, 1),
        ("R1", 5, 5, 0),
        ("R2", 5, 5, 0),
    ] {
        let kicad = children(AFTER, reference);
        assert_eq!(
            (kicad.outlines.len(), kicad.fills.len(), kicad.points.len()),
            (outlines, fills, points),
            "{reference}: what KiCad wrote"
        );
        assert_same(&children(&written, reference), &kicad, reference);
        if reference != "R2" {
            let before = children(BEFORE, reference);
            assert!(
                !close(&before.outlines, &kicad.outlines) || !close(&before.points, &kicad.points),
                "{reference} did not change in KiCad, so it shows nothing"
            );
        }
    }
}

/// A placement that changes nothing leaves the footprint's text as it was.
#[test]
fn an_unchanged_placement_keeps_the_zones_text() {
    let (x, y, rotation) = children(BEFORE, "R2").placement;
    let update = FootprintPlacementUpdate::Set { x, y, rotation };
    let updated =
        prepare_closed_board_footprint_update(BEFORE, "R2", update, FootprintLocks::Include)
            .unwrap();
    assert_eq!(updated, BEFORE);
}

/// KiCad 10.99 wrote both boards' rule areas at the same place, one in board
/// coordinates and one in the footprint's frame. Placed anew, the first moves
/// its outline and the second keeps it, and both put it at the same place.
#[test]
fn a_10_99_board_keeps_its_outlines_and_points() {
    for (reference, x, y, rotation) in [
        ("R1", 33.0, 28.5, 0.0),
        ("R2", 47.0, 35.0, -30.0),
        ("R3", 31.0, 55.0, 135.0),
        ("R4", 55.5, 44.0, 90.0),
    ] {
        let update = FootprintPlacementUpdate::Set { x, y, rotation };
        let place = |board| {
            let updated = prepare_closed_board_footprint_update(
                board,
                reference,
                update,
                FootprintLocks::Include,
            )
            .unwrap();
            children(&updated, reference)
        };
        let nightly = place(RULE_AREAS_10_99);
        assert_eq!(
            nightly.outlines,
            children(RULE_AREAS_10_99, reference).outlines,
            "{reference}"
        );
        let on_board: Coordinates = nightly
            .outlines
            .iter()
            .map(|&(lx, ly)| copperpour_sexp::geometry::transform_pad(lx, ly, x, y, rotation))
            .collect();
        let kicad_10 = place(RULE_AREAS_10).outlines;
        // The two files differ by up to 1 nm before the change, too.
        assert!(
            on_board.len() == kicad_10.len()
                && on_board
                    .iter()
                    .zip(&kicad_10)
                    .all(|(a, b)| (a.0 - b.0).abs() < 2.5e-6 && (a.1 - b.1).abs() < 2.5e-6),
            "{reference}: {on_board:?}\n{kicad_10:?}"
        );
    }

    let points = children(POINTS_10_99, "J1").points;
    assert!(!points.is_empty());
    let update = FootprintPlacementUpdate::Set {
        x: 10.0,
        y: 20.0,
        rotation: 45.0,
    };
    let updated =
        prepare_closed_board_footprint_update(POINTS_10_99, "J1", update, FootprintLocks::Include)
            .unwrap();
    assert_eq!(children(&updated, "J1").points, points);
}

/// A zone's fill is in board coordinates in every version, so it moves on a
/// board that keeps the outline. `BEFORE` with only its version raised: no
/// KiCad 10.99 file with a filled footprint zone is at hand.
#[test]
fn a_fill_moves_whatever_the_boards_version() {
    let (x, y, rotation) = children(AFTER, "R1").placement;
    let update = FootprintPlacementUpdate::Set { x, y, rotation };
    for (version, outline_moves) in [("20260615", true), ("20260616", false)] {
        let board = BEFORE.replacen("(version 20260206)", &format!("(version {version})"), 1);
        assert_ne!(board, BEFORE);
        let updated =
            prepare_closed_board_footprint_update(&board, "R1", update, FootprintLocks::Include)
                .unwrap();
        let got = children(&updated, "R1");
        assert!(close(&got.fills, &children(AFTER, "R1").fills), "{version}");
        let outlines = if outline_moves { AFTER } else { BEFORE };
        assert!(
            close(&got.outlines, &children(outlines, "R1").outlines),
            "{version}: {:?}",
            got.outlines
        );
    }
}

/// A corner that is not `(xy x y)` with finite numbers, or that would not be
/// finite once moved, is refused: KiCad writes none of these.
#[test]
fn a_zone_corner_that_cannot_be_moved_is_refused() {
    let update = FootprintPlacementUpdate::Move { x: 1.0, y: 2.0 };
    for (from, to) in [
        ("(xy 28.73 30.635)", "(xy 28.73 oops)"),
        ("(xy 28.73 30.635)", "(xy 28.73 inf)"),
        ("(xy 28.73 30.635)", "(xy 28.73)"),
        ("(xy 28.73 30.635)", "(xy 28.73 30.635 0)"),
        (
            "(xy 28.73 30.635)",
            "(xy 28.73 30.635 (xy 0.00000000000000000000 0))",
        ),
        ("(at 30 30)", "(at inf 30)"),
        ("(at 30 30)", "(at 30 30 inf)"),
    ] {
        let broken = BEFORE.replacen(from, to, 1);
        assert_ne!(broken, BEFORE);
        let result =
            prepare_closed_board_footprint_update(&broken, "J1", update, FootprintLocks::Include);
        assert!(
            matches!(&result, Err(ClosedBoardError::Unusable(reason)) if reason.contains("has an invalid (")),
            "{to}: {}",
            result.map_or_else(|error| format!("{error:?}"), |_| "written".to_string())
        );
    }
}

/// `place_component` puts a library footprint's rule area and point where
/// KiCad 10.0.9 does (`PLACED`), and on a board of version 20260616 leaves
/// them in the footprint's frame, as the library has them.
#[tokio::test]
async fn place_component_puts_zones_and_points_at_the_footprint() {
    const TAG: &str = "Tag-Connect_TC2030-IDC-NL_2x03_P1.27mm_Vertical";
    const OSC: &str = "Oscillator_SMD_SeikoEpson_TG2520SMN-xxx-xxxxxx-4Pin_2.5x2.0mm";
    const DIP: &str = "SW_DIP_SPSTx01_Slide_Copal_CHS-01A_W5.08mm_P1.27mm_JPin";
    let library = |entry: &str| {
        std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/closed_board_footprint_zones/library")
                .join(format!("{entry}.kicad_mod")),
        )
        .unwrap()
    };
    for version in ["20260206", "20260616"] {
        let tmp = tempfile::tempdir().unwrap();
        let pretty = tmp.path().join("Parts.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        for entry in [TAG, OSC, DIP] {
            std::fs::write(pretty.join(format!("{entry}.kicad_mod")), library(entry)).unwrap();
        }
        let board = library_fixture(tmp.path(), "Parts", &pretty);
        let empty = std::fs::read_to_string(&board).unwrap();
        let versioned = empty.replacen("(version 20260206)", &format!("(version {version})"), 1);
        std::fs::write(&board, versioned).unwrap();

        for (reference, entry) in [("J1", TAG), ("Y1", OSC), ("S1", DIP), ("S2", DIP)] {
            let kicad = children(PLACED, reference);
            let (x, y, rotation) = kicad.placement;
            let args = json!({
                "board": board.to_string_lossy(),
                "footprint": format!("Parts:{entry}"),
                "reference": reference,
                "x": x, "y": y, "rotation": rotation,
            });
            let result = handle_place_component(&args, &test_ctx()).await.unwrap();
            assert!(!result.is_error, "{reference}: {:?}", result.content);

            let got = children(&std::fs::read_to_string(&board).unwrap(), reference);
            assert!(kicad.outlines.len() + kicad.points.len() > 0);
            if version == "20260206" {
                assert_same(&got, &kicad, reference);
            } else {
                let source = copperpour_sexp::parse_sexp(&library(entry)).unwrap();
                let mut own = Vec::new();
                for zone in source.find_all("zone") {
                    coordinates(zone, &mut own);
                }
                assert_eq!(got.outlines, own, "{reference} on {version}");
                let mut own = Vec::new();
                for point in source.find_all("point") {
                    coordinates(point, &mut own);
                }
                assert_eq!(got.points, own, "{reference} on {version}");
            }
        }
    }
}

/// `flip_component` mirrors a footprint's points and moves them to the other
/// side's layer as KiCad 10.0.9 does (`FLIPPED`), from either side.
#[tokio::test]
async fn flip_component_mirrors_points_as_in_kicad() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("b.kicad_pcb");
    std::fs::write(&path, BEFORE).unwrap();
    for (reference, layer, point_layer) in [
        ("S1", "B.Cu", "B.Fab"),
        ("S2", "F.Cu", "F.Fab"),
        ("S3", "B.Cu", "B.Fab"),
    ] {
        let args =
            json!({ "board": path.to_string_lossy(), "reference": reference, "layer": layer });
        let result = handle_flip_component(&args, &test_ctx()).await.unwrap();
        assert!(!result.is_error, "{reference}: {:?}", result.content);

        let kicad = children(FLIPPED, reference);
        assert_eq!(kicad.point_layers, [point_layer], "{reference}");
        let written = std::fs::read_to_string(&path).unwrap();
        assert_same(&children(&written, reference), &kicad, reference);
    }
}

/// On a KiCad 10.99 board a point is in the footprint's frame, so the flip
/// mirrors it about 0. On the board that is the mirror image about the
/// footprint, as on a KiCad 10 one. Its layer stays: `PCB_POINT::Flip` in
/// KiCad's `master` changes it only for a point no footprint owns.
#[test]
fn a_10_99_boards_points_are_mirrored_in_the_footprints_frame() {
    for reference in ["J1", "U2", "P2"] {
        let on_board = |found: &Children| {
            let (x, y, rotation) = found.placement;
            let (px, py) = found.points[0];
            copperpour_sexp::geometry::transform_pad(px, py, x, y, rotation)
        };
        let before = children(POINTS_10_99, reference);
        let (updated, changed) = prepare_closed_board_footprint_side(
            POINTS_10_99,
            reference,
            None,
            "B.Cu",
            FootprintLocks::Include,
        )
        .unwrap();
        assert!(changed);
        let after = children(&updated, reference);
        assert_eq!(after.point_layers, ["F.Fab"], "{reference}");
        let (x, y) = before.points[0];
        assert_eq!(after.points, [(x, -y)], "{reference}");
        let (x, y) = on_board(&before);
        assert!(
            close(
                &vec![on_board(&after)],
                &vec![(x, 2.0 * before.placement.1 - y)]
            ),
            "{reference}: {after:?}"
        );
    }
}

/// `place_component` on `B.Cu` puts a library point where KiCad 10.0.9 has it
/// after the same placement and flip, and on a board of version 20260616
/// mirrors it in the footprint's frame and keeps its layer.
#[tokio::test]
async fn place_component_on_the_back_mirrors_points() {
    const DIP: &str = "SW_DIP_SPSTx01_Slide_Copal_CHS-01A_W5.08mm_P1.27mm_JPin";
    let library = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../copperpour-core/tests/fixtures/closed_board_footprint_zones/library")
        .join(format!("{DIP}.kicad_mod"));
    for version in ["20260206", "20260616"] {
        let tmp = tempfile::tempdir().unwrap();
        let pretty = tmp.path().join("Parts.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        std::fs::copy(&library, pretty.join(format!("{DIP}.kicad_mod"))).unwrap();
        let board = library_fixture(tmp.path(), "Parts", &pretty);
        let empty = std::fs::read_to_string(&board).unwrap();
        let versioned = empty.replacen("(version 20260206)", &format!("(version {version})"), 1);
        std::fs::write(&board, versioned).unwrap();
        for reference in ["S1", "S3"] {
            let (x, y, rotation) = children(FLIPPED, reference).placement;
            let args = json!({
                "board": board.to_string_lossy(),
                "footprint": format!("Parts:{DIP}"),
                "reference": reference,
                "x": x, "y": y, "rotation": rotation, "layer": "B.Cu",
            });
            let result = handle_place_component(&args, &test_ctx()).await.unwrap();
            assert!(!result.is_error, "{reference}: {:?}", result.content);
            let got = children(&std::fs::read_to_string(&board).unwrap(), reference);
            let mut expected = children(FLIPPED, reference);
            if version == "20260616" {
                // The library has it at 2.54/0.
                expected.points = vec![(2.54, 0.0)];
                expected.point_layers = vec!["F.Fab".to_string()];
            }
            assert_same(&got, &expected, &format!("{reference} on {version}"));
        }
    }
}

/// A point that cannot be mirrored refuses the flip: KiCad writes none of
/// these.
#[test]
fn a_point_that_cannot_be_flipped_is_refused() {
    for (from, to, named) in [
        ("(at 72.54 60)", "(at 72.54 oops)", "invalid (at"),
        ("(at 72.54 60)", "(at 72.54 inf)", "invalid (at"),
        ("(at 72.54 60)", "(at 72.54 60 90)", "invalid (at"),
        ("(at 72.54 60)", "", "exactly one direct (at"),
        (
            "(at 72.54 60)",
            "(at 72.54 60) (layer \"F.Fab\")",
            "exactly one direct (layer",
        ),
    ] {
        let broken = BEFORE.replacen(from, to, 1);
        assert_ne!(broken, BEFORE);
        let result = prepare_closed_board_footprint_side(
            &broken,
            "S3",
            None,
            "B.Cu",
            FootprintLocks::Include,
        );
        assert!(
            matches!(&result, Err(ClosedBoardError::Unusable(reason)) if reason.contains(named)),
            "{to}: {}",
            result.map_or_else(|error| format!("{error:?}"), |_| "written".to_string())
        );
    }
}
