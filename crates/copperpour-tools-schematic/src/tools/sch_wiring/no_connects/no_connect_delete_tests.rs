use crate::tools::sch_wiring::no_connects::*;
use crate::tools::ToolContext;
use serde_json::json;

use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use std::sync::Arc;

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

/// Tab-indented, multi-line no-connects — the shape eeschema and this
/// crate's own writer both produce. The old literal-string search looked
/// for `(no_connect (at X Y)` on one line, which no real file contains.
fn schematic_with_two_no_connects() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nc.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch
	(version 20250610)
	(generator \"eeschema\")
	(uuid \"root\")
	(paper \"A4\")
	(no_connect
		(at 127 63.5)
		(uuid \"nc-1\")
	)
	(no_connect
		(at 140 70)
		(uuid \"nc-2\")
	)
)
",
    )
    .unwrap();
    (dir, path)
}

#[tokio::test]
async fn delete_no_connect_removes_a_multiline_block() {
    let (_d, path) = schematic_with_two_no_connects();
    let result = handle_delete_no_connect(
        &json!({ "schematic": path.display().to_string(), "x": 127.0, "y": 63.5 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        !after.contains("nc-1"),
        "the targeted no-connect is still on disk: {after}"
    );
    assert!(after.contains("nc-2"), "deleted the wrong block: {after}");
    assert!(
        copperpour_sexp::parse_sexp(&after).is_ok(),
        "file no longer parses: {after}"
    );
}

#[tokio::test]
async fn deleting_a_missing_no_connect_reports_an_error() {
    let (_d, path) = schematic_with_two_no_connects();
    let before = std::fs::read_to_string(&path).unwrap();
    let result = handle_delete_no_connect(
        &json!({ "schematic": path.display().to_string(), "x": 999.0, "y": 999.0 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error, "a miss must not report success");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before,
        "a failed delete must leave the file byte-identical"
    );
}

/// The batch variant used to count `.is_ok()` on a handler that returns
/// `Ok(CallToolResult::error(..))` for a miss, so it reported a deletion
/// for every position whether or not anything was removed.
#[tokio::test]
async fn batch_delete_counts_only_what_it_removed() {
    let (_d, path) = schematic_with_two_no_connects();
    let result = handle_batch_delete_no_connect(
        &json!({
            "schematic": path.display().to_string(),
            "positions": [ { "x": 127.0, "y": 63.5 }, { "x": 999.0, "y": 999.0 } ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["deleted"], 1, "only one position exists: {body}");
    assert_eq!(
        body["errors"].as_array().map(|e| e.len()),
        Some(1),
        "the missing position must be reported: {body}"
    );

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains("nc-1"));
    assert!(after.contains("nc-2"));
}
