use super::super::{Terms, cleanup_rank, measure, terms, verdict};
use super::{SPARSE, Sheet, TOOL, compare, delete_junction_at, handler, ok, wire};
use copperpour_sexp::parse_sexp;
use serde_json::json;

#[tokio::test]
async fn a_branch_or_attachment_excludes_the_joint_from_wire_bends() {
    let handler = handler().await;
    let bend = Sheet::input(SPARSE);
    let (x, y) = (20.32, 20.32);
    wire(&handler, &bend, &[[15.24, y, x, y], [x, y, x, 25.4]]).await;

    for (tool, args) in [
        ("add_junction", json!({"x": x, "y": y})),
        ("add_no_connect", json!({"x": x, "y": y})),
        (
            "add_bus",
            json!({"x1": 17.78, "y1": y, "x2": 22.86, "y2": y}),
        ),
    ] {
        let sheet = bend.fork();
        ok(&handler, &sheet, tool, args).await;
        let result = ok(&handler, &sheet, TOOL, json!({})).await;
        assert_eq!(result["score"]["wire_bends"], 0, "{tool}: {result}");
    }

    for (attachment, segment) in [
        ("third wire end", [x, y, 25.4, y]),
        ("wire interior", [x, 17.78, x, 27.94]),
    ] {
        let sheet = bend.fork();
        wire(&handler, &sheet, &[segment]).await;
        delete_junction_at(&handler, &sheet, x, y).await;
        let result = ok(&handler, &sheet, TOOL, json!({})).await;
        assert_eq!(result["score"]["wire_bends"], 0, "{attachment}: {result}");
    }
}

#[tokio::test]
async fn sheet_pins_and_bus_entries_exclude_bends_without_a_junction_dot() {
    let handler = handler().await;
    for (attachment, x, dx) in [("sheet pin", 81.28, 12.7), ("bus entry", 213.36, -12.7)] {
        let sheet = Sheet::input("wire_end_junctions_kicad10.kicad_sch");
        let y = 147.32;
        wire(&handler, &sheet, &[[x, y, x + dx, y], [x, y, x, 134.62]]).await;
        // The wire tool adds a dot. Remove it so only the attachment excludes the bend.
        delete_junction_at(&handler, &sheet, x, y).await;
        let result = ok(&handler, &sheet, TOOL, json!({})).await;
        assert_eq!(result["score"]["wire_bends"], 0, "{attachment}: {result}");
    }
}

#[tokio::test]
async fn stacked_wires_leaving_a_joint_on_the_same_side_are_not_a_split() {
    let handler = handler().await;
    let sheet = Sheet::input(SPARSE);
    wire(
        &handler,
        &sheet,
        &[[15.24, 20.32, 20.32, 20.32], [15.24, 20.32, 22.86, 20.32]],
    )
    .await;
    let result = ok(&handler, &sheet, TOOL, json!({})).await;
    assert_eq!(result["score"]["split_runs"], 0, "{result}");
}

#[tokio::test]
async fn the_bend_score_groups_nearby_ends_within_its_tolerance() {
    let handler = handler().await;
    let sheet = Sheet::input(SPARSE);
    wire(
        &handler,
        &sheet,
        &[[15.24, 20.32, 20.32, 20.32], [20.32, 21.59, 20.32, 30.48]],
    )
    .await;
    // Rigid moves preserve off-grid geometry. Leave a 0.005 mm gap.
    ok(
        &handler,
        &sheet,
        "move_region",
        json!({"x1": 19.0, "y1": 21.0, "x2": 22.0, "y2": 31.0,
               "dx": 0.0, "dy": -1.265, "include": "all"}),
    )
    .await;
    let result = ok(&handler, &sheet, TOOL, json!({})).await;
    assert_eq!(result["score"]["wire_bends"], 1, "{result}");
}

#[tokio::test]
async fn on_grid_diagonal_segments_form_a_split_run() {
    let handler = handler().await;
    let sheet = Sheet::input(SPARSE);
    wire(
        &handler,
        &sheet,
        &[[12.7, 30.48, 20.32, 38.1], [20.32, 38.1, 27.94, 45.72]],
    )
    .await;
    let result = ok(&handler, &sheet, TOOL, json!({})).await;
    assert_eq!(result["score"]["split_runs"], 1, "{result}");
}

#[tokio::test]
async fn total_length_uses_the_diagonal_distance_and_rounds_once() {
    let handler = handler().await;
    let baseline = Sheet::input(SPARSE);
    let sheet = baseline.fork();
    wire(
        &handler,
        &sheet,
        &[[12.7, 12.7, 20.32, 20.32], [12.7, 30.48, 20.32, 38.1]],
    )
    .await;
    let result = compare(&handler, &baseline, &sheet, &[]).await;
    // Two diagonals of 7.62 mm per side contribute 21.5526… mm together.
    assert_eq!(result["delta"]["wire_length_mm"], 21.553);
}

const MIDWIRE_JUNCTION: &str = "power_driver_priority_kicad10/midwire_junction/ERC_same_name_local_global_power_port.kicad_sch";

#[tokio::test]
async fn colocated_supplies_need_both_an_interior_wire_and_a_junction() {
    let handler = handler().await;
    let supplies = Sheet::input(SPARSE);
    let (x, y) = (20.32, 20.32);
    for rotation in [0, 180] {
        ok(
            &handler,
            &supplies,
            "add_power_symbol",
            json!({"power_net": "+5V", "x": x, "y": y, "rotation": rotation}),
        )
        .await;
    }

    let dot_only = supplies.fork();
    ok(&handler, &dot_only, "add_junction", json!({"x": x, "y": y})).await;

    let wire_and_dot = supplies.fork();
    wire(&handler, &wire_and_dot, &[[12.7, y, 27.94, y]]).await;
    let wire_only = wire_and_dot.fork();
    delete_junction_at(&handler, &wire_only, x, y).await;

    for (attachment, sheet, expected) in [
        ("dot only", dot_only, 0),
        ("wire only", wire_only, 0),
        ("wire and dot", wire_and_dot, 1),
    ] {
        let result = ok(&handler, &sheet, TOOL, json!({})).await;
        assert_eq!(
            result["score"]["redundant_power_symbols"], expected,
            "{attachment}: {result}"
        );
    }
}

#[tokio::test]
async fn different_supplies_on_one_drawn_node_are_not_redundant() {
    let handler = handler().await;
    let sheet = Sheet::input(MIDWIRE_JUNCTION);
    let result = ok(&handler, &sheet, TOOL, json!({})).await;
    assert_eq!(result["score"]["redundant_power_symbols"], 0, "{result}");
}

#[tokio::test]
async fn disconnected_wire_ends_and_labels_have_positive_counts() {
    let handler = handler().await;
    let baseline = Sheet::input(SPARSE);
    let sheet = baseline.fork();
    wire(&handler, &sheet, &[[12.7, 20.32, 20.32, 20.32]]).await;
    ok(
        &handler,
        &sheet,
        "add_schematic_net_label",
        json!({"net": "SIGNAL", "x": 20.32, "y": 25.4}),
    )
    .await;
    let result = compare(&handler, &baseline, &sheet, &[]).await;
    assert_eq!(result["delta"]["dangling_wire_end"], 2, "{result}");
    assert_eq!(result["delta"]["floating_label"], 1, "{result}");
}

#[tokio::test]
async fn overlapping_resistors_score_one_component_overlap() {
    let handler = handler().await;
    let sheet = Sheet::input(SPARSE);
    ok(
        &handler,
        &sheet,
        "add_schematic_component",
        json!({"lib_id": "Device:R", "reference": "R100", "x": 38.1, "y": 38.1}),
    )
    .await;
    let result = ok(&handler, &sheet, TOOL, json!({})).await;
    assert_eq!(result["score"]["component_overlap"], 1, "{result}");
}

#[tokio::test]
async fn an_isolated_resistor_adds_two_unconnected_pins() {
    let handler = handler().await;
    let baseline = Sheet::input(SPARSE);
    let sheet = baseline.fork();
    ok(
        &handler,
        &sheet,
        "add_schematic_component",
        json!({"lib_id": "Device:R", "reference": "R100", "x": 25.4, "y": 25.4}),
    )
    .await;
    let result = compare(&handler, &baseline, &sheet, &[]).await;
    assert_eq!(result["delta"]["unconnected_pin"], 2, "{result}");
}

fn score_delta(changes: &[(&'static str, i64)]) -> Terms {
    let mut delta: Terms = terms().map(|key| (key, Some(0))).collect();
    delta.extend(changes.iter().map(|&(key, n)| (key, Some(n))));
    delta
}

#[test]
fn tier_a_and_b_regressions_veto_a_simpler_wire() {
    for term in [
        "label_overlap",
        "wire_overlap",
        "dangling_wire_end",
        "floating_label",
        "unconnected_pin",
        "text_overlap_text",
        "wire_pin_text_overlap",
        "pin_contact",
        "short_pin_wire",
    ] {
        let delta = score_delta(&[(term, 1), ("wire_bends", -2)]);
        assert_eq!(verdict(&delta, &[]), "not_improved", "{term}");
    }
}

#[test]
fn wire_simplicity_terms_can_trade_against_one_another() {
    for term in ["diagonal_wires", "redundant_power_symbols"] {
        let delta = score_delta(&[(term, 1), ("wire_bends", -2)]);
        assert_eq!(verdict(&delta, &[]), "improved", "{term}");
    }
}

#[test]
fn cleanup_ranks_a_connectivity_improvement_ahead_of_better_legibility() {
    let empty = parse_sexp("(kicad_sch)").unwrap();
    let score = |floating_labels, text_overlaps| {
        let mut score = measure(&empty, Default::default());
        score.terms.insert("floating_label", Some(floating_labels));
        score.terms.insert("text_overlap_text", Some(text_overlaps));
        score
    };
    let baseline = score(1, 2);
    let connectivity = cleanup_rank(&baseline, &score(0, 2)).unwrap();
    let legibility = cleanup_rank(&baseline, &score(1, 0)).unwrap();
    assert!(
        connectivity < legibility,
        "{connectivity:?} vs {legibility:?}"
    );
}
