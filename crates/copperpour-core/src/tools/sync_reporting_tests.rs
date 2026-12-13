//! Real pending-store deduplication at the schematic-to-board boundary.
use super::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override;
use super::project_file_writer_tests::{body_of, served_call};
use crate::mcp::handler::McpHandler;
use crate::tools::{cli::test_support::write_script, ServerConfig};
use serde_json::json;
use std::sync::{atomic::Ordering, Arc, Mutex};

#[tokio::test]
async fn sync_deduplicates_distinct_planning_failures_separately() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("carrier.kicad_pcb");
    let schematic = board.with_extension("kicad_sch");
    std::fs::write(
        &board,
        include_bytes!("../../tests/fixtures/specctra_two_resistors.kicad_pcb"),
    )
    .unwrap();
    std::fs::write(
        &schematic,
        include_bytes!("../../tests/fixtures/structural_scans_kicad10.kicad_sch"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("carrier.net"),
        include_bytes!("../../tests/fixtures/pcb_sync_multi_unit_keyed_kicad10/kk_sync.net"),
    )
    .unwrap();
    let cli = write_script(
        dir.path(),
        "sync-report",
        r#"#!/bin/sh
cp "$(dirname "$0")/carrier.net" "$5"
"#,
        r#"@copy /Y "%~dp0carrier.net" "%~5" >nul
"#,
    );
    let fault = Arc::new(Mutex::new("GetItems"));
    let fail = fault.clone();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let seen = commands.clone();
    let kicad = spawn_kicad_holding_board_with_reply_override(
        &board,
        Vec::new(),
        move |command| {
            let name = command.type_url.rsplit('.').next().unwrap();
            seen.lock().unwrap().push(name.to_owned());
            (name == *fail.lock().unwrap()).then(Default::default)
        },
        |_| None,
    );
    let handler = McpHandler::new(ServerConfig {
        kicad_cli: cli.display().to_string(),
        ipc_address: kicad.address().into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    for command in ["GetItems", "GetOpenDocuments", "GetItems"] {
        *fault.lock().unwrap() = command;
        let result = served_call(
            &handler,
            "update_pcb_from_schematic",
            json!({"board": board, "schematic": schematic, "dry_run": true}),
        )
        .await;
        let reply = body_of(&result);
        assert!(result.is_error, "{reply:#}");
        assert_eq!(reply["outcome"]["status"], "failed", "{reply:#}");
        assert!(reply.get("error").is_none(), "{reply:#}");
        assert_eq!(commands.lock().unwrap().last().unwrap(), command);
    }
    let reports = reporter.list_pending();
    assert_eq!(reports.len(), 2, "{reports:#?}");
    let mut counts = reports
        .iter()
        .map(|report| report.count)
        .collect::<Vec<_>>();
    counts.sort_unstable();
    assert_eq!(counts, [1, 2]);
    assert!(reports.iter().all(|report| {
        report.payload.tool.as_deref() == Some("update_pcb_from_schematic")
            && report.payload.error_kind.as_deref() == Some("handler_error")
    }));
    // Neither served fingerprint should match dispatch's generic fallback.
    reporter.capture_tool_error(
        "update_pcb_from_schematic",
        "handler_error",
        "tool returned an error",
        None,
        None,
        Vec::new(),
    );
    assert_eq!(reporter.list_pending().len(), 3);
    assert!(!commands
        .lock()
        .unwrap()
        .iter()
        .any(|name| name == "BeginCommit"));
    assert_eq!(sent.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn sync_update_diagnostics_stay_out_of_pending_summaries() {
    let handler = McpHandler::new(ServerConfig::default()).await.unwrap();
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    let diagnostic = "test rejected the update batch";
    reporter.capture_tool_error(
        "update_pcb_from_schematic",
        "ipc_outcome_unknown",
        diagnostic,
        None,
        None,
        Vec::new(),
    );
    let reports = reporter.list_pending();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].count, 1);
    assert_eq!(reports[0].payload.category, "wrong_result");
    assert!(!reports[0].payload.summary.contains(diagnostic));
    assert_eq!(sent.load(Ordering::SeqCst), 0);
}
