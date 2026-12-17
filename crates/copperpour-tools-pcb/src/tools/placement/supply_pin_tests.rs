use super::tests::{score_scoped, FIXTURE};
use super::*;
use crate::test_support::{result_json, served_tool, test_ctx};
use serde_json::Value;
use std::path::Path;

const MCU: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../copperpour-sexp/tests/fixtures/placement/supply_pins.kicad_pcb"
);

fn pair(cap: &str, ic: &str, pin: &str) -> Value {
    json!({"capacitor_reference": cap, "ic_reference": ic, "pin_number": pin})
}

#[tokio::test]
async fn explicit_supply_pins_prove_only_the_named_caps_on_a_nine_reference_rail() {
    let before = std::fs::read(MCU).unwrap();
    let mut args = json!({"board": MCU, "board_source": "saved"});
    let (_, control, _) = served_tool("score_placement", args.clone()).await;
    assert_eq!(control["score"], 100);
    assert_eq!(control["uncoupled_caps"], json!(["C1", "C2"]));
    assert_eq!(control["decoupling_associations"], json!([]));
    args["decoupling_associations"] = json!([]);
    assert_eq!(
        served_tool("score_placement", args.clone()).await.1,
        control
    );
    let c1 = pair("C1", "U1", "1");
    let c2 = pair("C2", "U1", "17");
    args["decoupling_associations"] = json!([c1]);
    let (_, one, _) = served_tool("score_placement", args.clone()).await;
    assert_eq!(one["uncoupled_caps"], json!(["C2"]), "{one}");
    assert_eq!(
        one["unproven_decoupling_caps"],
        json!([{
            "reference":"C2","value":"100nF","reason":"every non-ground net exceeds the conservative fanout limit of 8 references"
        }])
    );
    args["decoupling_associations"] = json!([c2, c1]);
    let (error, body, _) = served_tool("score_placement", args).await;
    assert!(!error, "{body}");
    assert_eq!(body["score"], 100);
    assert_eq!(body["uncoupled_caps"], json!([]));
    assert_eq!(body["unproven_decoupling_caps"], json!([]));
    assert_eq!(
        body["decoupling_associations"],
        json!([
            {
                "reference":"C1","value":"100nF","ic":"U1","pin_number":"1",
                "qualifying_net":"+3V3","net_reference_count":9,
                "distance_mm":2.0,"limit_mm":2.5,"status":"within_limit"
            },
            {
                "reference":"C2","value":"100nF","ic":"U1","pin_number":"17",
                "qualifying_net":"+3V3","net_reference_count":9,
                "distance_mm":2.0,"limit_mm":2.5,"status":"within_limit"
            }
        ])
    );
    // Both endpoints are numbered 1. C2's own pad must not stand in for U1.1.
    let other = score_scoped(
        Path::new(MCU),
        json!({"decoupling_associations":[pair("C2","U1","1")]}),
    )
    .await;
    assert_eq!(other["decoupling_associations"][0]["distance_mm"], 11.768);
    assert_eq!(std::fs::read(MCU).unwrap(), before);
}

async fn move_c1(board: &str, x: f64, y: f64) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("moved.kicad_pcb");
    std::fs::copy(board, &path).unwrap();
    let (error, body, _) = served_tool(
        "move_component",
        json!({
            "board":path,"reference":"C1","x":x,"y":y
        }),
    )
    .await;
    assert!(!error, "{body}");
    (dir, path)
}

#[tokio::test]
async fn a_displaced_cap_is_judged_against_its_own_pin_even_beside_another_vdd() {
    // Move C1 beside C2. C1.2 (107.135, 101.4) is 11.31 across and 4.2 down from U1.1.
    let (_dir, path) = move_c1(MCU, 106.655, 101.4).await;
    let pairs = json!([pair("C1", "U1", "1"), pair("C2", "U1", "17")]);
    let body = score_scoped(
        &path,
        json!({"references":["C1"], "decoupling_associations":pairs}),
    )
    .await;
    assert_eq!(body["footprints_scored"], 1);
    assert_eq!(body["score"], 85, "{body}");
    assert_eq!(body["deductions"][0]["references"], json!(["C1"]));
    assert_eq!(
        body["deductions"][0]["detail"],
        "C1 (100nF, limit 2.5 mm) is 12.065 mm from IC U1 pin 1 via +3V3 (9 references)"
    );
    assert_eq!(
        body["decoupling_associations"],
        json!([
            {
                "reference":"C1","value":"100nF","ic":"U1","pin_number":"1",
                "qualifying_net":"+3V3","net_reference_count":9,
                "distance_mm":12.065,"limit_mm":2.5,"status":"too_far"
            }
        ])
    );
    let ic = score_scoped(
        &path,
        json!({"references":["U1"],"decoupling_associations":pairs}),
    )
    .await;
    assert_eq!(ic["decoupling_associations"], json!([]));
    assert_eq!(ic["score"], 100);
}

#[tokio::test]
async fn a_connector_does_not_exempt_an_explicitly_paired_capacitor() {
    // The automatic check waives C1 here: its centre is 1.61 mm from J1's courtyard.
    let (_dir, path) = move_c1(FIXTURE, 16.0, 20.0).await;
    let body = score_scoped(
        &path,
        json!({"references":["C1"],"decoupling_associations":[pair("C1","U1","8")]}),
    )
    .await;
    assert_eq!(body["interface_filter_caps"], json!([]));
    assert_eq!(body["score"], 85);
    assert_eq!(body["decoupling_associations"][0]["distance_mm"], 12.106);
}

#[tokio::test]
async fn the_pin_distance_limit_is_inclusive_before_display_rounding() {
    // At x = 92.945, C1.2 to U1.1 spans 2.4 by 0.7 mm: exactly 2.5 mm.
    for (x, status, score) in [(92.945, "within_limit", 100), (92.944999, "too_far", 85)] {
        let (_dir, path) = move_c1(MCU, x, 96.5).await;
        let body = score_scoped(
            &path,
            json!({"references":["C1"],"decoupling_associations":[pair("C1","U1","1")]}),
        )
        .await;
        let row = &body["decoupling_associations"][0];
        assert_eq!(row["distance_mm"], 2.5);
        assert_eq!(row["status"], status, "{body}");
        assert_eq!(body["score"], score);
    }
}

#[tokio::test]
async fn a_named_pin_overrides_automatic_scoring_only_for_its_capacitor() {
    // Rotated C2.1 (30, 15.48) to U1.8 (27.474999, 18.094999), not the IC courtyard.
    let board = Path::new(FIXTURE);
    let body = score_scoped(
        board,
        json!({"decoupling_associations":[pair("C2","U1","8")]}),
    )
    .await;
    let rows = &body["decoupling_associations"];
    assert_eq!(rows[0]["distance_mm"], 3.635, "{body}");
    assert_eq!(rows[0]["pin_number"], "8");
    assert_eq!(
        body["deductions"][0]["detail"],
        "C2 (100nF, limit 2.5 mm) is 3.635 mm from IC U1 pin 8 via VCC (4 references); \
         C1 (100nF, limit 2.5 mm) is 2.642 mm from IC U1 via VCC (4 references)"
    );
    // C1 still measures from (20, 15) to the courtyard corner at (21.3, 17.3).
    assert_eq!(
        rows[1],
        json!({
            "reference":"C1","value":"100nF","ic":"U1",
            "qualifying_net":"VCC","net_reference_count":4,
            "distance_mm":2.642,"limit_mm":2.5,"status":"too_far"
        })
    );
}

#[tokio::test]
async fn invalid_supply_pins_are_refused_even_outside_the_selection() {
    let before = std::fs::read(MCU).unwrap();
    for (cap, ic, pin, reason) in [
        ("C9", "U1", "1", "C9 is not on this board"),
        ("C1", "U9", "1", "U9 is not on this board"),
        ("TP1", "U1", "1", "expected a C"),
        ("C1", "J1", "1", "expected a U"),
        ("C1", "U1", "99", "no connected pad"),
        ("C1", "U1", "2", "no connected pad"),
        ("C1", "U1", "16", "GND"),
        ("C1", "U1", "5", "no pad on +3V3_A"),
        ("C2", "U1", "1", "more than once"),
    ] {
        let (error, body, captured) = served_tool(
            "score_placement",
            json!({
                "board":MCU,"board_source":"saved","references":["U1"],
                "decoupling_associations":[pair("C2","U1","17"),pair(cap,ic,pin)]
            }),
        )
        .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(
            body["error"]["field"], "decoupling_associations[1]",
            "{body}"
        );
        let detail = body["error"]["reason"].as_str().unwrap();
        assert!(detail.contains(&format!("{cap} -> {ic}.{pin}")), "{detail}");
        assert!(detail.contains(reason), "{detail}");
        assert_eq!(captured, 0);
        assert_eq!(std::fs::read(MCU).unwrap(), before);
    }
}

#[tokio::test]
async fn a_duplicate_footprint_reference_is_ambiguous_before_its_pads_are_used() {
    let board = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-core/tests/fixtures/field_style_duplicate_reference_kicad10.kicad_pcb"
    );
    let (error, body, captured) = served_tool(
        "score_placement",
        json!({
            "board":board,"board_source":"saved","decoupling_associations":[pair("R1","U1","1")]
        }),
    )
    .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "ambiguous_target");
    assert_eq!(body["error"]["target"], "R1");
    assert_eq!(body["error"]["candidates"].as_array().unwrap().len(), 2);
    assert!(body["message"].as_str().unwrap().contains("R1 -> U1.1"));
    assert_eq!(captured, 0);
}

#[test]
fn a_cap_without_a_limit_or_scorable_geometry_is_not_silently_skipped() {
    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(MCU).unwrap()).unwrap();
    let index = PcbConnectivityIndex::build(&tree);
    let parts = footprint_courtyards(&tree);
    let values = footprint_values(&tree);
    let input = json!({"decoupling_associations":[pair("C1","U1","1")]});
    let requests = supply_pins::parse(&input).unwrap();
    let mut unsupported = values.clone();
    unsupported.insert("C1".into(), "22pF".into());
    for (parts, values, reason) in [
        (
            parts.items.as_slice(),
            &unsupported,
            "no supported decoupling value",
        ),
        (&[][..], &values, "no scorable footprint geometry"),
    ] {
        let Err(refusal) = supply_pins::resolve(&requests, &tree, parts, values, &index) else {
            panic!("{reason}")
        };
        let body = result_json(&refusal);
        assert!(refusal.is_error);
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
    }
}

#[tokio::test]
async fn malformed_supply_associations_fail_before_reading_the_board() {
    for bad in [
        json!(null),
        json!({}),
        json!([["C1", "U1", "1"]]),
        json!([{"capacitor_reference":"C1","ic_reference":"U1","pin_number":1}]),
        json!([pair("C1", "U1", " ")]),
        json!([{"capacitor_reference":"C1","ic_reference":"U1","pin_number":"1","other":true}]),
    ] {
        let result = handle_score_placement(
            &json!({"board":"absent.kicad_pcb","decoupling_associations":bad}),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body = result_json(&result);
        assert!(result.is_error, "{bad}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{bad}: {body}");
        assert!(
            body["error"]["field"]
                .as_str()
                .unwrap()
                .starts_with("decoupling_associations"),
            "{bad}: {body}"
        );
    }
}
