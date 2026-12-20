//! Real pending-store reporting at the schematic-to-board boundary.
use super::pcb_board::board_mock::{
    kicad_bounding_boxes, spawn_kicad_holding_board_with_reply_override,
};
use super::project_file_writer_tests::{body_of, served_call};
use crate::mcp::handler::McpHandler;
use crate::tools::{ServerConfig, cli::test_support::write_script};
use copperpour_ipc::{builders::pack_any, proto::kiapi};
use kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode, commands, types};
use prost::Message;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};

fn sync_cli(dir: &Path) -> PathBuf {
    write_script(
        dir,
        "sync-report",
        r#"#!/bin/sh
cp "$(dirname "$0")/carrier.net" "$5"
"#,
        r#"@copy /Y "%~dp0carrier.net" "%~5" >nul
"#,
    )
}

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
    let cli = sync_cli(dir.path());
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
    assert!(
        !commands
            .lock()
            .unwrap()
            .iter()
            .any(|name| name == "BeginCommit")
    );
    assert_eq!(sent.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn sync_queues_rejected_apply_without_persisting_its_diagnostic() {
    const TOOL: &str = "update_pcb_from_schematic";
    const DIAGNOSTIC: &str = "test rejected the update batch";
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("carrier.kicad_pcb");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pcb_sync_foreign_instances_kicad10");
    let schematic = fixture.join("project.kicad_sch");
    let board_text = include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");
    std::fs::write(&board, board_text).unwrap();
    std::fs::copy(fixture.join("project.net"), dir.path().join("carrier.net")).unwrap();
    let mut resistor = kiapi::board::types::FootprintInstance::decode(
        include_bytes!("../../tests/fixtures/issue_474_r1.ipc.bin").as_slice(),
    )
    .unwrap();
    // Bind the captured R1 to the symbol in the exported netlist.
    resistor.symbol_path = Some(types::SheetPath {
        path: vec![types::Kiid {
            value: "cb73633d-0588-4c05-8386-c6f9a836d1b8".into(),
        }],
        path_human_readable: "/".into(),
    });
    resistor
        .definition
        .as_mut()
        .unwrap()
        .id
        .as_mut()
        .unwrap()
        .entry_name = "R_0603_1608Metric".into();
    let resistor = pack_any(&resistor, "kiapi.board.types.FootprintInstance");
    let kicad = spawn_kicad_holding_board_with_reply_override(
        &board,
        Vec::new(),
        |command| {
            command
                .type_url
                .ends_with(".UpdateItems")
                .then(|| ApiResponse {
                    status: Some(ApiResponseStatus {
                        status: ApiStatusCode::AsBadRequest as i32,
                        error_message: DIAGNOSTIC.into(),
                    }),
                    ..Default::default()
                })
        },
        move |command| {
            let reply = match command.type_url.rsplit('.').next().unwrap() {
                "GetItems" => {
                    let request = commands::GetItems::decode(command.value.as_slice()).unwrap();
                    let mut items = Vec::new();
                    if request
                        .types
                        .contains(&(types::KiCadObjectType::KotPcbFootprint as i32))
                    {
                        items.push(resistor.clone());
                    }
                    pack_any(
                        &commands::GetItemsResponse {
                            items,
                            status: types::ItemRequestStatus::IrsOk as i32,
                            ..Default::default()
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    )
                }
                "GetNets" => pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: vec![
                            copperpour_ipc::builders::net("VCC", 1),
                            copperpour_ipc::builders::net("GND", 2),
                        ],
                    },
                    "kiapi.board.commands.NetsResponse",
                ),
                "GetBoundingBox" => kicad_bounding_boxes(command, |_| (0.0, 0.0, 1.0, 1.0)),
                "SaveDocumentToString" => pack_any(
                    &commands::SavedDocumentResponse {
                        document: commands::SaveDocumentToString::decode(command.value.as_slice())
                            .unwrap()
                            .document,
                        contents: board_text.into(),
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ),
                "GetVersion" => pack_any(
                    &commands::GetVersionResponse {
                        version: Some(types::KiCadVersion {
                            major: 10,
                            patch: 8,
                            ..Default::default()
                        }),
                    },
                    "kiapi.common.commands.GetVersionResponse",
                ),
                "BeginCommit" => pack_any(
                    &commands::BeginCommitResponse {
                        id: Some(types::Kiid {
                            value: "sync".into(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                ),
                "EndCommit" => pack_any(
                    &commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                ),
                _ => return None,
            };
            Some(reply)
        },
    );
    let handler = McpHandler::new(ServerConfig {
        kicad_cli: sync_cli(dir.path()).display().to_string(),
        ipc_address: kicad.address().into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    let mut args = json!({"board": board, "schematic": schematic, "dry_run": true});
    let preview = served_call(&handler, TOOL, args.clone()).await;
    let plan = body_of(&preview);
    assert!(!preview.is_error, "{plan:#}");
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(
        plan["coverage"]["footprints_updated"]["planned"], 1,
        "{plan:#}"
    );
    assert!(reporter.list_pending().is_empty());

    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = served_call(&handler, TOOL, args).await;
    let reply = body_of(&result);
    assert!(result.is_error, "{reply:#}");
    assert_eq!(reply["error"]["kind"], "ipc_outcome_unknown", "{reply:#}");
    assert_eq!(reply["outcome"]["status"], "uncertain", "{reply:#}");
    assert!(
        reply["error"]["reason"]
            .as_str()
            .unwrap()
            .contains(DIAGNOSTIC),
        "{reply:#}"
    );

    let reports = reporter.list_pending();
    assert_eq!(reports.len(), 1, "{reports:#?}");
    assert_eq!(reports[0].count, 1);
    assert_eq!(reports[0].payload.tool.as_deref(), Some(TOOL));
    assert_eq!(
        reports[0].payload.error_kind.as_deref(),
        Some("ipc_outcome_unknown")
    );
    assert_eq!(reports[0].payload.category, "wrong_result");
    assert!(!reports[0].payload.summary.contains(DIAGNOSTIC));
    assert!(
        !reports[0].summary.contains(DIAGNOSTIC),
        "pending report summary includes the rejection diagnostic: {}",
        reports[0].summary
    );
    assert_eq!(sent.load(Ordering::SeqCst), 0);
}
