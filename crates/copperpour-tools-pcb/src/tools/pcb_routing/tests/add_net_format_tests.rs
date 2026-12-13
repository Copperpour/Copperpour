use super::*;
use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use std::sync::Arc;

fn test_ctx() -> ToolContext {
    ToolContext::new(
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

/// Runs add_net against a throwaway copy of `board` and returns the
/// handler result together with the file as it stands afterwards, so a
/// test can assert both what the caller was told and what was written.
async fn add_net_to(board: &str) -> (CallToolResult, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, board).unwrap();
    let result = handle_add_net(
        &json!({ "board": path.to_str().unwrap(), "net_name": "NEWNET" }),
        &test_ctx(),
    )
    .await
    .expect("handler should return");
    let after = std::fs::read_to_string(&path).unwrap();
    (result, after)
}

fn text_of(result: &CallToolResult) -> String {
    match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    }
}

/// A KiCad 10 board has no net table at all, so there is nothing an insert
/// can add. Writing one anyway is the "reports success, does nothing"
/// pattern — the board would be unchanged in KiCad's eyes while the caller
/// was told the net existed.
#[tokio::test]
async fn a_kicad_10_board_is_refused_rather_than_silently_edited() {
    let board = "(kicad_pcb\n\t(version 20260206)\n\
            \t(segment (start 0 0) (end 1 0) (net \"GND\"))\n)\n";
    let (result, after) = add_net_to(board).await;
    assert!(result.is_error, "must fail closed: {}", text_of(&result));
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("unsupported_capability")
    );
    let msg = text_of(&result);
    assert!(msg.contains("KiCad 10"), "{msg}");
    assert!(msg.contains("route_trace"), "must point somewhere: {msg}");
    assert_eq!(after, board, "the board must not be touched");
}

/// Even with no net named anywhere, the format version still identifies a
/// KiCad 10 board, and refusing is the safe direction when structure alone
/// cannot say.
#[tokio::test]
async fn a_blank_kicad_10_board_is_refused_on_its_version() {
    let board = "(kicad_pcb\n\t(version 20260306)\n\t(generator \"pcbnew\")\n)\n";
    let (result, after) = add_net_to(board).await;
    assert!(result.is_error, "{}", text_of(&result));
    assert_eq!(after, board);
}

#[tokio::test]
async fn a_legacy_board_still_gets_its_net() {
    let board = "(kicad_pcb\n  (version 20241229)\n  (net 0 \"\")\n  (net 1 \"GND\")\n)\n";
    let (result, after) = add_net_to(board).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
            after,
            "(kicad_pcb\n  (version 20241229)\n  (net 0 \"\")\n  (net 1 \"GND\")\n\t(net 2 \"NEWNET\")\n)\n"
        );
}

#[tokio::test]
async fn an_existing_legacy_net_returns_its_id_without_writing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("board.kicad_pcb");
    let original = "(kicad_pcb\n\t(version 20241229)\n\t(net 0 \"\")\n\t(net 7 \"GND\")\n)\n";
    std::fs::write(&path, original).unwrap();

    let result = handle_add_net(
        &json!({ "board": path.to_str().unwrap(), "net_name": "GND" }),
        &test_ctx(),
    )
    .await
    .expect("handler should return");
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(body["net_id"], 7);
    assert_eq!(body["created"], false);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[tokio::test]
async fn a_new_legacy_net_escapes_its_name_and_preserves_crlf() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("board.kicad_pcb");
    let original = "(kicad_pcb\r\n\t(version 20241229)\r\n\t(net 0 \"\")\r\n)\r\n";
    std::fs::write(&path, original).unwrap();
    let result = handle_add_net(
        &json!({ "board": path.to_str().unwrap(), "net_name": "A\\\"B" }),
        &test_ctx(),
    )
    .await
    .expect("handler should return");
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "(kicad_pcb\r\n\t(version 20241229)\r\n\t(net 0 \"\")\r\n\t(net 1 \"A\\\\\\\"B\")\r\n)\r\n"
    );
}

/// The old id was `content.matches("(net ").count()`, which counted every
/// reference on every pad, segment and zone — so on any real board the
/// "next" id collided with ids already in use.
#[tokio::test]
async fn the_next_id_is_one_past_the_highest_not_a_count_of_occurrences() {
    let board = "(kicad_pcb\n  (version 20241229)\n  (net 0 \"\")\n  (net 1 \"GND\")\n  \
            (net 7 \"VCC\")\n  (segment (start 0 0) (end 1 0) (net 7))\n  \
            (segment (start 1 0) (end 2 0) (net 7))\n)\n";
    let (result, after) = add_net_to(board).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert!(after.contains("(net 8 \"NEWNET\")"), "{after}");
}

/// A 9.99 development build wrote the legacy shape with a 2025 version
/// number; treating it as KiCad 10 on the version alone would refuse a
/// board that an insert works perfectly well on.
#[tokio::test]
async fn a_9_99_development_format_is_treated_as_legacy() {
    let board = "(kicad_pcb\n  (version 20250610)\n  (net 0 \"\")\n)\n";
    let (result, after) = add_net_to(board).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert!(after.contains("(net 1 \"NEWNET\")"), "{after}");
}
