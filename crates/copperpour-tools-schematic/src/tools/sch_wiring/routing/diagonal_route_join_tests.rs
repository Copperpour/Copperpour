use crate::tools::sch_wiring::routing::*;
use copperpour_sexp::{parser::parse_sexp, schematic::extract_wires};

#[test]
fn the_route_join_calculation_sees_a_foreign_label_at_the_diagonal_cutoff() {
    let before = include_str!(
        "../../../../../copperpour-core/tests/fixtures/label_attachment_kicad10/precision-before/opamp_stage.kicad_sch"
    );
    let tree = parse_sexp(before).unwrap();
    let from = (20.0, 20.0);
    // Public routing still refuses near-axis diagonals. Test the join
    // calculation here, without relaxing that preflight policy.
    for (to, expected) in [
        (
            (120.0377, 20.0007),
            vec!["label REVIEW_BOUNDARY at (64.7193, 20.0005) on net REVIEW_BOUNDARY"],
        ),
        ((120.0377, 20.002), vec![]),
    ] {
        let guard = RouteGuard::new(&tree, from, &[to]).unwrap();
        let candidate = parse_sexp(&draw_route(before, &[from, to])).unwrap();
        assert_eq!(
            guard.foreign_joins_with_wires(&candidate, &extract_wires(&candidate)),
            expected,
            "{to:?}"
        );
    }
}
