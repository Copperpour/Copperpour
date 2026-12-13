use super::*;
use crate::mcp::{error::extract_error_kind, protocol::ToolContent};
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
use std::sync::Arc;

const CARRY: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/no_connect_carry_kicad10.kicad_sch");
const R2_MARKER: &str = "1a251b9a-30be-43fa-bf5f-04706ed82788";

fn test_ctx() -> ToolContext {
    ToolContext::<crate::tools::Standalone>::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    )
}

fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("carry.kicad_sch");
    std::fs::write(&path, CARRY).unwrap();
    (directory, path)
}

fn text(result: &CallToolResult) -> serde_json::Value {
    let ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text result");
    };
    serde_json::from_str(text).unwrap()
}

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
