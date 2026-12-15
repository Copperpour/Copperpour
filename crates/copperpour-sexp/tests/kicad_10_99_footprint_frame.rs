//! KiCad 10.99 (board version 20260616 and later) writes a footprint's zone
//! outlines and `(point …)`s in the footprint's frame, where KiCad 10 wrote
//! them in board coordinates. Each `kicad_10_99_footprint_frame/` board is a
//! KiCad 10 board re-saved by a KiCad 10.99 build (see its README), so both
//! files hold the same board: every item must measure the same in each.

use copperpour_sexp::board::{footprint_zones_in_footprint_frame, FOOTPRINT_FRAME_ZONES_VERSION};
use copperpour_sexp::bounds::board_item_bounds;
use copperpour_sexp::parse_sexp;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn board(path: &str) -> copperpour_sexp::SexpNode {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read fixture {}: {e}", path.display()));
    parse_sexp(&text).unwrap_or_else(|e| panic!("{} does not parse: {e}", path.display()))
}

/// The KiCad 10 board and its KiCad 10.99 copy.
const PAIRS: [(&str, &str); 3] = [
    // Seven footprints with a `(point …)`, two of them turned.
    (
        "pic_programmer.kicad_pcb",
        "kicad_10_99_footprint_frame/pic_programmer.kicad_pcb",
    ),
    // A rule area in each of four footprints: 0° and 90° on the front,
    // turned and flipped on the back.
    (
        "kicad_10_99_footprint_frame/footprint_rule_areas_kicad10.kicad_pcb",
        "kicad_10_99_footprint_frame/footprint_rule_areas.kicad_pcb",
    ),
    // A footprint rule area at 0°: only the move to its position differs.
    (
        "../../../copperpour-core/tests/fixtures/zone_stitching_footprint_keepout_kicad10.kicad_pcb",
        "kicad_10_99_footprint_frame/zone_stitching_footprint_keepout.kicad_pcb",
    ),
];

#[test]
fn the_version_says_which_frame_footprint_zones_are_in() {
    for (kicad10, kicad10_99) in PAIRS {
        assert!(
            !footprint_zones_in_footprint_frame(&board(kicad10)),
            "{kicad10}"
        );
        assert!(
            footprint_zones_in_footprint_frame(&board(kicad10_99)),
            "{kicad10_99}"
        );
    }
    let version = |v: u32| parse_sexp(&format!("(kicad_pcb (version {v}))")).unwrap();
    assert!(!footprint_zones_in_footprint_frame(&version(
        FOOTPRINT_FRAME_ZONES_VERSION - 1
    )));
    assert!(footprint_zones_in_footprint_frame(&version(
        FOOTPRINT_FRAME_ZONES_VERSION
    )));
    assert!(!footprint_zones_in_footprint_frame(
        &parse_sexp("(kicad_pcb)").unwrap()
    ));
}

#[test]
fn a_kicad_10_99_board_measures_like_its_kicad_10_original() {
    // KiCad writes 6 decimals in both: a transformed point can differ by one.
    const TOLERANCE_MM: f64 = 1e-5;
    for (kicad10, kicad10_99) in PAIRS {
        let by_uuid = |path: &str| {
            let bounds = board_item_bounds(&board(path));
            assert_eq!(bounds.skipped, 0, "{path}");
            let boxes: BTreeMap<String, _> = bounds
                .items
                .iter()
                .map(|item| (item.uuid.clone().expect("KiCad writes a uuid"), item.bbox))
                .collect();
            (boxes, bounds.not_measured)
        };
        let (old, old_not_measured) = by_uuid(kicad10);
        let (new, new_not_measured) = by_uuid(kicad10_99);
        assert_eq!(old_not_measured, new_not_measured, "{kicad10_99}");
        assert_eq!(
            old.keys().collect::<Vec<_>>(),
            new.keys().collect::<Vec<_>>(),
            "{kicad10_99}"
        );
        for (uuid, a) in &old {
            let b = new[uuid];
            let close = [(a.0, b.0), (a.1, b.1), (a.2, b.2), (a.3, b.3)]
                .iter()
                .all(|(x, y)| (x - y).abs() < TOLERANCE_MM);
            assert!(
                close,
                "{kicad10_99}: item {uuid} measures {b:?}, KiCad 10 {a:?}"
            );
        }
    }
}
