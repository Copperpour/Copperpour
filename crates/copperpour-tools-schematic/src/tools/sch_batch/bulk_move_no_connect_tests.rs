use super::*;
use crate::mcp::error::extract_error_kind;

const CARRY: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/no_connect_carry_kicad10.kicad_sch");
const R2_MARKER: &str = "1a251b9a-30be-43fa-bf5f-04706ed82788";

use copperpour_tool_api::test_support::test_ctx;

fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    copperpour_tool_api::test_support::temp_file("carry.kicad_sch", CARRY)
}

use copperpour_tool_api::test_support::result_json as text;

/// A bulk shift reconciles junctions like the single-component move, so it
/// owes the markers the same trip (#626).
#[tokio::test]
async fn a_bulk_shift_carries_the_marker_and_adds_no_dot() {
    let (_directory, path) = fixture();
    // R2 pin 1 goes from (158.75, 156.21) to (154.94, 160.02), mid-span on
    // the NETB wire — the same arrival the single-component move lands on.
    let result = handle_bulk_move(
        &json!({ "schematic": path, "references": ["R2"], "dx": -3.81, "dy": 3.81 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");
    let response = text(&result);

    assert_eq!(response["no_connects_moved_count"], 1, "{response}");
    assert_eq!(
        response["no_connects_moved"][0]["uuid"], R2_MARKER,
        "{response}"
    );
    assert_eq!(
        response["no_connects_moved"][0]["to"],
        json!({ "x": 154.94, "y": 160.02 }),
        "{response}"
    );
    assert_eq!(response["junctions_added_count"], 0, "{response}");

    let committed = std::fs::read_to_string(&path).unwrap();
    assert!(committed.contains("(at 154.94 160.02)"), "{committed}");
}

#[tokio::test]
async fn a_bulk_shift_that_cannot_follow_a_marker_writes_nothing() {
    let (_directory, path) = fixture();
    // R3 alone leaves R5 pin 1 behind under the marker they share.
    let result = handle_bulk_move(
        &json!({ "schematic": path, "references": ["R3"], "dx": -12.7, "dy": 0 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error, "{result:?}");
    assert_eq!(
        extract_error_kind(&result),
        Some("ambiguous_target".to_string()),
        "{result:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), CARRY);
}
