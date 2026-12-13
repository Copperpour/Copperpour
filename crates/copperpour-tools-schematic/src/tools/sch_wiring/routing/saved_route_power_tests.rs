use crate::tools::sch_connectivity::schematic_point;
use crate::tools::sch_wiring::routing::*;
use copperpour_sexp::parser::parse_sexp;

#[test]
fn saved_route_uses_effective_power_drivers_at_connected_pins() {
    const FIXTURES: &str = concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"),
        "/tests/fixtures/power_driver_priority_kicad10"
    );
    for (case, primary) in [
        ("before", "VCC"),
        ("midwire", "GND"),
        ("midwire_junction", "VCC"),
        ("passive_alternate", "GND"),
    ] {
        let path = format!("{FIXTURES}/{case}/ERC_same_name_local_global_power_port.kicad_sch");
        let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        let guard = RouteGuard::for_saved_pins(&tree, (134.62, 96.52), (160.02, 88.9)).unwrap();
        let rail = guard
            .terminals
            .iter()
            .find(|t| schematic_point(t.at.0, t.at.1) == schematic_point(134.62, 88.9))
            .unwrap();
        assert_eq!(rail.net, format!(" on net {primary}"), "{case}");
    }
}
