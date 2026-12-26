//! #1567: an IPC endpoint without a PCB editor (or without `GetOpenDocuments`)
//! must return `editor_unavailable` (`no_pcb_editor_at_endpoint` / `unknown`)
//! with no issue report across every board-bound tool, rather than `handler_error`.
//! `get_component_list`, `set_pad_net`, `get_teardrop_settings`, and `set_teardrop_settings`
//! must also turn `AS_BUSY` / `AS_NOT_READY` before any standing change into
//! retry-safe `plan_blocked` with no issue report.

use super::pcb_board::board_mock::{board_document, spawn_kicad_holding_board_with_reply_override};
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_ipc::builders::{any_is, pack_any};
use copperpour_ipc::proto::kiapi;
use kiapi::board::types as board;
use kiapi::common::ApiStatusCode;
use prost::Message;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const TWO_RESISTORS_PCB: &str =
    include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");
const SOCKET_MOD: &str = include_str!("../../tests/fixtures/socket_kicad10.kicad_mod");
const SES_FIXTURE: &str =
    include_str!("../../tests/fixtures/specctra_two_resistors_locked.freerouting-2.3.0.ses");
const MANIFEST_FIXTURE: &str =
    include_str!("../../tests/fixtures/specctra_stock_roundrect.konnect-manifest.json");
const TEARDROP_PCB: &str =
    include_str!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.kicad_pcb");
const TEARDROP_CAPTURE: &[u8] =
    include_bytes!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.ipc.bin");

const TEARDROP_VIA: &str = "db24f42e-63bc-4e53-a1a7-509928ef3cd6";

fn status_reply(status: ApiStatusCode, error_message: &str) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message: error_message.to_string(),
        }),
        header: None,
        message: None,
    }
}

async fn served_call(
    address: &str,
    tool: &str,
    arguments: Value,
) -> (bool, Value, Vec<crate::issue_reporting::PendingReport>) {
    let handler = McpHandler::new(ServerConfig {
        ipc_address: address.to_string(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1567,
            "method": "tools/call",
            "params": {
                "name": tool,
                "arguments": arguments,
            }
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(sent.load(Ordering::SeqCst), 0, "{tool}");
    let is_error = response["isError"] == true;
    let body: Value =
        serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    (is_error, body, reporter.list_pending())
}

fn setup_temp_project(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let board = dir.join("specctra_two_resistors.kicad_pcb");
    std::fs::write(&board, TWO_RESISTORS_PCB).unwrap();

    let pretty = dir.join("TestLib.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join("socket_kicad10.kicad_mod"), SOCKET_MOD).unwrap();
    std::fs::write(
        dir.join("fp-lib-table"),
        "(fp_lib_table\n  (version 7)\n  (lib (name \"TestLib\")(type \"KiCad\")(uri \"${KIPRJMOD}/TestLib.pretty\")(options \"\")(descr \"\"))\n)\n",
    )
    .unwrap();

    let ses = dir.join("route.ses");
    std::fs::write(&ses, SES_FIXTURE).unwrap();
    let manifest = dir.join("route.dsn.copperpour.json");
    std::fs::write(&manifest, MANIFEST_FIXTURE).unwrap();

    (board, ses, manifest)
}

#[tokio::test]
async fn unserved_pcb_editor_returns_editor_unavailable_without_issue_report() {
    for (status, error_message, expected_cause) in [
        (
            ApiStatusCode::AsUnhandled,
            "no handler available for request of type kiapi.common.commands.GetOpenDocuments",
            "no_pcb_editor_at_endpoint",
        ),
        (ApiStatusCode::AsUnimplemented, "not implemented", "unknown"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (board, ses, manifest) = setup_temp_project(dir.path());
        let routed = dir.path().join("routed.kicad_pcb");
        std::fs::write(&routed, TWO_RESISTORS_PCB).unwrap();
        std::fs::write(board.with_extension("kicad_pro"), "{}").unwrap();
        let board_before = std::fs::read(&board).unwrap();

        let commands = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = commands.clone();
        let server = crate::test_support::MockIpcServer::spawn("unserved-1567", move |request| {
            let url = request.message.unwrap().type_url;
            recorded
                .lock()
                .unwrap()
                .push(url.rsplit('.').next().unwrap_or(&url).to_string());
            status_reply(status, error_message)
        });

        let cases = vec![
            ("get_component_list", json!({ "board": board })),
            (
                "edit_component",
                json!({ "board": board, "reference": "R1", "dnp": true }),
            ),
            (
                "place_component_array",
                json!({
                    "board": board,
                    "footprint": "TestLib:socket_kicad10",
                    "start_x": 10.0,
                    "start_y": 10.0,
                    "count_x": 1,
                    "spacing_x": 5.0
                }),
            ),
            (
                "align_components",
                json!({
                    "board": board,
                    "references": ["R1", "R2"],
                    "axis": "x",
                    "value": 10.0
                }),
            ),
            (
                "delete_trace",
                json!({ "board": board, "uuid": "00000000-0000-4000-8000-000000000001" }),
            ),
            (
                "modify_trace",
                json!({
                    "board": board,
                    "uuid": "00000000-0000-4000-8000-000000000001",
                    "net_name": "GND",
                    "layer": "F.Cu",
                    "x1": 0.0,
                    "y1": 0.0,
                    "x2": 5.0,
                    "y2": 0.0
                }),
            ),
            (
                "export_specctra_dsn",
                json!({"board": board, "output": dir.path().join("board.dsn")}),
            ),
            (
                "plan_specctra_ses_import",
                json!({
                    "board": board,
                    "ses_path": ses,
                    "manifest_path": manifest
                }),
            ),
            (
                "apply_specctra_ses",
                json!({
                    "board": board,
                    "ses_path": ses,
                    "manifest_path": manifest,
                    "candidate_output_path": dir.path().join("candidate.kicad_pcb")
                }),
            ),
            (
                "plan_routed_board_import",
                json!({ "board": board, "routed_board_path": routed }),
            ),
        ];

        for (tool, args) in cases {
            commands.lock().unwrap().clear();
            let (is_error, body, reports) = served_call(server.address(), tool, args).await;
            assert!(is_error, "{tool} ({status:?}): {body}");
            assert_eq!(
                body["error"]["kind"], "editor_unavailable",
                "{tool} ({status:?}): {body}"
            );
            assert_eq!(
                body["error"]["editor"], "pcb",
                "{tool} ({status:?}): {body}"
            );
            assert_eq!(
                body["recovery"]["cause"], expected_cause,
                "{tool} ({status:?}): {body}"
            );
            assert_eq!(
                body["recovery"]["mutation_outcome"], "none",
                "{tool} ({status:?}): {body}"
            );
            assert_eq!(
                body["recovery"]["retry_safe"], false,
                "{tool} ({status:?}): {body}"
            );
            assert!(
                reports.is_empty(),
                "{tool} ({status:?}) must not capture an issue report: {reports:?}"
            );
            assert_eq!(
                commands.lock().unwrap().as_slice(),
                ["GetOpenDocuments"],
                "{tool} ({status:?})"
            );
            assert_eq!(std::fs::read(&board).unwrap(), board_before, "{tool}");
            assert!(!dir.path().join("board.dsn").exists());
            assert!(!dir.path().join("board.dsn.copperpour.json").exists());
        }
    }

    // Contrast: an unexpected rejection on GetOpenDocuments still surfaces
    // handler_error and captures an issue report, proving capture is active.
    let dir = tempfile::tempdir().unwrap();
    let (board, _, _) = setup_temp_project(dir.path());
    let bad_server = crate::test_support::MockIpcServer::spawn("bad-req-1567", |_| {
        status_reply(ApiStatusCode::AsBadRequest, "unexpected discovery error")
    });
    let (is_error, body, reports) = served_call(
        bad_server.address(),
        "get_component_list",
        json!({ "board": board }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert_eq!(reports.len(), 1, "{body}");
    assert_eq!(
        reports[0].payload.tool.as_deref(),
        Some("get_component_list")
    );
}

#[tokio::test]
async fn dsn_export_reports_only_unexpected_failures() {
    let dir = tempfile::tempdir().unwrap();
    let (board, _, _) = setup_temp_project(dir.path());
    let output = dir.path().join("board.dsn");
    let manifest = dir.path().join("board.dsn.copperpour.json");
    let args = json!({"board":board, "output":output});
    let tool = "export_specctra_dsn";
    let server = crate::test_support::MockIpcServer::spawn("dsn-discovery", |_| {
        status_reply(ApiStatusCode::AsBadRequest, "unexpected discovery error")
    });
    let (error, body, reports) = served_call(server.address(), tool, args.clone()).await;
    assert!(
        error && body.to_string().contains("unexpected discovery error"),
        "{body}"
    );
    assert_eq!(body["error"]["kind"], "handler_error");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].payload.tool.as_deref(), Some(tool));
    assert!(!output.exists() && !manifest.exists());

    let malformed = crate::test_support::MockIpcServer::spawn("dsn-no-status", |_| {
        kiapi::common::ApiResponse::default()
    });
    let (error, body, reports) = served_call(malformed.address(), tool, args.clone()).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("missing its status"), "{body}");
    assert!(!body.to_string().contains("mutation"), "{body}");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].count, 1);
    assert_eq!(reports[0].payload.tool.as_deref(), Some(tool));
    assert!(!output.exists() && !manifest.exists());

    // On Unix a file used as a parent fails resolution with ENOTDIR, not ENOENT.
    #[cfg(unix)]
    {
        let mut bad_parent = args.clone();
        bad_parent["board"] = json!(board.join("nested.kicad_pcb"));
        let (error, body, reports) = served_call(server.address(), tool, bad_parent).await;
        assert!(
            error && body["message"].as_str().unwrap().contains("resolve board"),
            "{body}"
        );
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(reports.len(), 1);
        assert!(!output.exists() && !manifest.exists());
    }

    let mut missing = args.clone();
    missing["board"] = json!(dir.path().join("missing.kicad_pcb"));
    let mut empty = args.clone();
    empty["manifest_output_path"] = json!("");
    for (arguments, kind, diagnostic) in [
        (missing, "file_not_found", "missing.kicad_pcb"),
        (empty, "invalid_argument", "manifest_output_path"),
    ] {
        let (error, body, reports) = served_call(server.address(), tool, arguments).await;
        assert!(
            error && body["message"].as_str().unwrap().contains(diagnostic),
            "{body}"
        );
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert!(reports.is_empty() && !output.exists() && !manifest.exists());
    }

    let busy = crate::test_support::MockIpcServer::spawn("dsn-busy", |_| {
        status_reply(ApiStatusCode::AsBusy, "busy")
    });
    let (error, body, reports) = served_call(busy.address(), tool, args.clone()).await;
    assert!(
        error && body["message"].as_str().unwrap().contains("busy"),
        "{body}"
    );
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], tool);
    assert!(reports.is_empty() && !output.exists() && !manifest.exists());

    let other = dir.path().join("other.kicad_pcb");
    std::fs::copy(&board, &other).unwrap();
    let wrong = super::pcb_board::board_mock::spawn_kicad_holding_board(&other, |_| None);
    let (error, body, reports) = served_call(wrong.address(), tool, args.clone()).await;
    assert!(
        error && body.to_string().contains("other.kicad_pcb"),
        "{body}"
    );
    assert_eq!(body["error"]["kind"], "wrong_document", "{body}");
    assert!(reports.is_empty() && !output.exists() && !manifest.exists());

    let rules = board.with_extension("kicad_dru");
    std::fs::write(&rules, [0xff]).unwrap();
    let (error, body, reports) = served_call(server.address(), tool, args).await;
    assert!(
        error && body["message"].as_str().unwrap().contains("UTF-8"),
        "{body}"
    );
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(
        body["error"]["path"],
        rules.canonicalize().unwrap().display().to_string()
    );
    assert!(reports.is_empty() && !output.exists() && !manifest.exists());
    assert_eq!(std::fs::read_to_string(board).unwrap(), TWO_RESISTORS_PCB);
}

#[derive(Clone, Copy)]
enum TeardropFault {
    Open(ApiStatusCode),
    Version(ApiStatusCode),
    BeginCommit(ApiStatusCode),
    BusyFromBegin,
    Refill(ApiStatusCode),
    ZoneReadAfterRefill(ApiStatusCode),
    RefillAfterEdit(ApiStatusCode),
    RefillAfterErroredEndCommit(ApiStatusCode),
}

struct TeardropKicad {
    footprints: Vec<board::FootprintInstance>,
    vias: Vec<board::Via>,
    zones: Vec<prost_types::Any>,
    writes: Arc<Mutex<Vec<String>>>,
    refill_requested: Arc<AtomicBool>,
    fault: TeardropFault,
}

fn spawn_teardrop_kicad(
    board_path: &Path,
    fault: TeardropFault,
) -> (crate::test_support::MockIpcServer, Arc<Mutex<Vec<String>>>) {
    let captured = kiapi::common::commands::GetItemsResponse::decode(TEARDROP_CAPTURE).unwrap();
    let tree = copperpour_sexp::parse_sexp(TEARDROP_PCB).unwrap();
    let mut footprints = Vec::new();
    for node in tree.find_all("footprint") {
        let id = node.find_str("uuid").unwrap().to_string();
        let reference = node
            .find_all("property")
            .into_iter()
            .find(|p| p.get(1).and_then(|n| n.as_str()) == Some("Reference"))
            .and_then(|p| p.get(2).and_then(|n| n.as_str()))
            .unwrap()
            .to_string();
        let items = captured
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.Pad"))
            .filter(|item| {
                board::Pad::decode(item.value.as_slice())
                    .unwrap()
                    .parent
                    .is_some_and(|p| p.value == id)
            })
            .cloned()
            .collect();
        footprints.push(board::FootprintInstance {
            id: Some(kiapi::common::types::Kiid { value: id }),
            reference_field: Some(board::Field {
                name: "Reference".into(),
                text: Some(board::BoardText {
                    text: Some(kiapi::common::types::Text {
                        text: reference,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            definition: Some(board::Footprint {
                items,
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    let vias = captured
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.Via"))
        .map(|item| board::Via::decode(item.value.as_slice()).unwrap())
        .collect();
    let writes = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(Mutex::new(TeardropKicad {
        footprints,
        vias,
        zones: Vec::new(),
        writes: writes.clone(),
        refill_requested: Arc::new(AtomicBool::new(false)),
        fault,
    }));
    let document = board_document(&board_path.to_string_lossy());
    let server = crate::test_support::MockIpcServer::spawn("teardrops-1567", move |request| {
        use kiapi::common::commands;
        use kiapi::common::types::KiCadObjectType as Kot;
        let command = request.message.expect("command");
        let name = command.type_url.rsplit('.').next().unwrap().to_string();
        let mut held = state.lock().unwrap();
        if matches!(
            name.as_str(),
            "BeginCommit" | "EndCommit" | "UpdateItems" | "RefillZones"
        ) {
            held.writes.lock().unwrap().push(name.clone());
        }

        let fault = held.fault;
        if matches!(fault, TeardropFault::BusyFromBegin) && !held.writes.lock().unwrap().is_empty()
        {
            return status_reply(ApiStatusCode::AsBusy, &name);
        }
        let ok_reply = |message: Option<prost_types::Any>| kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message,
        };

        match name.as_str() {
            "GetOpenDocuments" => {
                if let TeardropFault::Open(code) = fault {
                    return status_reply(code, &format!("{code:?}"));
                }
                ok_reply(Some(pack_any(
                    &commands::GetOpenDocumentsResponse {
                        documents: vec![document.clone()],
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )))
            }
            "GetVersion" => {
                if let TeardropFault::Version(code) = fault {
                    return status_reply(code, &format!("{code:?}"));
                }
                ok_reply(Some(pack_any(
                    &commands::GetVersionResponse {
                        version: Some(kiapi::common::types::KiCadVersion {
                            major: 10,
                            minor: 0,
                            patch: 8,
                            full_version: "10.0.8".to_string(),
                        }),
                    },
                    "kiapi.common.commands.GetVersionResponse",
                )))
            }
            "SaveDocumentToString" => ok_reply(Some(pack_any(
                &commands::SavedDocumentResponse {
                    contents: TEARDROP_PCB.to_string(),
                    document: None,
                },
                "kiapi.common.commands.SavedDocumentResponse",
            ))),
            "GetItems" => {
                let req = commands::GetItems::decode(command.value.as_slice()).unwrap();
                let wants = |kind: Kot| req.types.contains(&(kind as i32));
                if wants(Kot::KotPcbZone)
                    && held.refill_requested.load(Ordering::SeqCst)
                    && let TeardropFault::ZoneReadAfterRefill(code) = fault
                {
                    return status_reply(code, &format!("{code:?}"));
                }
                let mut items = Vec::new();
                if wants(Kot::KotPcbPad) {
                    for fp in &held.footprints {
                        if let Some(def) = &fp.definition {
                            for item in &def.items {
                                if any_is(item, "kiapi.board.types.Pad") {
                                    items.push(item.clone());
                                }
                            }
                        }
                    }
                }
                if wants(Kot::KotPcbVia) {
                    for via in &held.vias {
                        items.push(pack_any(via, "kiapi.board.types.Via"));
                    }
                }
                if wants(Kot::KotPcbFootprint) {
                    for fp in &held.footprints {
                        items.push(pack_any(fp, "kiapi.board.types.FootprintInstance"));
                    }
                }
                if wants(Kot::KotPcbZone) {
                    items.extend(held.zones.clone());
                }
                ok_reply(Some(pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                )))
            }
            "BeginCommit" => {
                if let TeardropFault::BeginCommit(code) = fault {
                    return status_reply(code, &format!("{code:?}"));
                }
                ok_reply(Some(pack_any(
                    &commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "commit".into(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                )))
            }
            "UpdateItems" => {
                let req = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                let mut updated = Vec::new();
                for item in &req.items {
                    if any_is(item, "kiapi.board.types.Via") {
                        let via = board::Via::decode(item.value.as_slice()).unwrap();
                        let slot = held.vias.iter_mut().find(|v| v.id == via.id).unwrap();
                        *slot = via;
                    } else if any_is(item, "kiapi.board.types.FootprintInstance") {
                        let fp = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
                        let slot = held.footprints.iter_mut().find(|f| f.id == fp.id).unwrap();
                        *slot = fp;
                    }
                    updated.push(commands::ItemUpdateResult {
                        status: Some(commands::ItemStatus {
                            code: commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(item.clone()),
                    });
                }
                ok_reply(Some(pack_any(
                    &commands::UpdateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: updated,
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                )))
            }
            "EndCommit" => {
                let req = commands::EndCommit::decode(command.value.as_slice()).unwrap();
                if matches!(fault, TeardropFault::RefillAfterErroredEndCommit(_))
                    && req.action() == commands::CommitAction::CmaCommit
                {
                    return status_reply(
                        ApiStatusCode::AsBadRequest,
                        "commit reply lost after apply",
                    );
                }
                ok_reply(Some(pack_any(
                    &commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                )))
            }
            "RefillZones" => {
                match fault {
                    TeardropFault::Refill(code)
                    | TeardropFault::RefillAfterEdit(code)
                    | TeardropFault::RefillAfterErroredEndCommit(code) => {
                        return status_reply(code, &format!("{code:?}"));
                    }
                    _ => {}
                }
                held.refill_requested.store(true, Ordering::SeqCst);
                ok_reply(None)
            }
            _ => ok_reply(None),
        }
    });
    (server, writes)
}

#[tokio::test]
async fn get_component_list_unready_kicad_is_plan_blocked_without_report() {
    for (status, expected_status, text) in [
        (
            ApiStatusCode::AsBusy,
            "AS_BUSY",
            "KiCad is busy and cannot respond to API requests right now",
        ),
        (
            ApiStatusCode::AsNotReady,
            "AS_NOT_READY",
            "KiCad is not ready to reply",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (board, _, _) = setup_temp_project(dir.path());
        let reads = Arc::new(AtomicUsize::new(0));
        let recorded_reads = reads.clone();
        let server = spawn_kicad_holding_board_with_reply_override(
            &board,
            Vec::new(),
            move |command| {
                if command.type_url.ends_with("GetItems") {
                    recorded_reads.fetch_add(1, Ordering::SeqCst);
                    Some(status_reply(status, text))
                } else {
                    None
                }
            },
            |_| None,
        );
        let (is_error, body, reports) = served_call(
            server.address(),
            "get_component_list",
            json!({ "board": board }),
        )
        .await;
        assert_eq!(reads.load(Ordering::SeqCst), 1, "{status:?}");
        assert!(is_error, "{status:?}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{status:?}: {body}");
        assert_eq!(
            body["recovery"]["evidence"]["status"], expected_status,
            "{status:?}: {body}"
        );
        assert_eq!(
            body["recovery"]["mutation_outcome"], "none",
            "{status:?}: {body}"
        );
        assert_eq!(body["recovery"]["retry_safe"], true, "{status:?}: {body}");
        assert!(
            reports.is_empty(),
            "{status:?} must not report: {reports:?}"
        );
    }
}

/// A busy readback does not erase the refusal to open the commit.
#[tokio::test]
async fn a_busy_begin_blocks_the_served_pad_net_edit() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("teardrops_kicad10.kicad_pcb");
    std::fs::write(&board, TEARDROP_PCB).unwrap();
    let (server, writes) = spawn_teardrop_kicad(&board, TeardropFault::BusyFromBegin);
    let (is_error, body, reports) = served_call(
        server.address(),
        "set_pad_net",
        json!({"board": board, "reference": "R1", "pad_number": "2", "net_name": "VCC"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(
        message.starts_with("KiCad is busy (AS_BUSY), so nothing was applied"),
        "{body}"
    );
    assert!(message.contains("BeginCommit"), "{body}");
    assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
    assert_eq!(body["recovery"]["retry_safe"], true, "{body}");
    assert!(reports.is_empty(), "{reports:?}");
    assert_eq!(*writes.lock().unwrap(), ["BeginCommit"]);
    assert_eq!(std::fs::read_to_string(board).unwrap(), TEARDROP_PCB);
}

#[tokio::test]
async fn teardrop_tools_type_unready_kicad_before_change_and_report_after_change() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("teardrops_kicad10.kicad_pcb");
    std::fs::write(&board, TEARDROP_PCB).unwrap();

    // 1. get_teardrop_settings when GetVersion answers AS_BUSY / AS_NOT_READY -> plan_blocked, 0 reports.
    for (status, expected_status) in [
        (ApiStatusCode::AsBusy, "AS_BUSY"),
        (ApiStatusCode::AsNotReady, "AS_NOT_READY"),
    ] {
        let (server, writes) = spawn_teardrop_kicad(&board, TeardropFault::Version(status));
        let (is_error, body, reports) = served_call(
            server.address(),
            "get_teardrop_settings",
            json!({ "board": board }),
        )
        .await;
        assert!(is_error, "get_teardrop_settings {status:?}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(
            body["recovery"]["evidence"]["status"], expected_status,
            "{body}"
        );
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
        assert_eq!(body["recovery"]["retry_safe"], true, "{body}");
        assert!(
            writes.lock().unwrap().is_empty(),
            "{:?}",
            *writes.lock().unwrap()
        );
        assert!(reports.is_empty(), "{reports:?}");
    }

    // 2. set_teardrop_settings when GetOpenDocuments, GetVersion, or BeginCommit is AS_BUSY / AS_NOT_READY.
    let edit_args = json!({
        "board": board,
        "targets": { "vias": [TEARDROP_VIA] },
        "settings": { "enabled": false }
    });
    for (label, fault, expected_status, allowed_writes) in [
        (
            "open AS_BUSY",
            TeardropFault::Open(ApiStatusCode::AsBusy),
            "AS_BUSY",
            vec![],
        ),
        (
            "open AS_NOT_READY",
            TeardropFault::Open(ApiStatusCode::AsNotReady),
            "AS_NOT_READY",
            vec![],
        ),
        (
            "version AS_BUSY",
            TeardropFault::Version(ApiStatusCode::AsBusy),
            "AS_BUSY",
            vec![],
        ),
        (
            "version AS_NOT_READY",
            TeardropFault::Version(ApiStatusCode::AsNotReady),
            "AS_NOT_READY",
            vec![],
        ),
        (
            "begin_commit AS_BUSY",
            TeardropFault::BeginCommit(ApiStatusCode::AsBusy),
            "AS_BUSY",
            vec!["BeginCommit"],
        ),
        (
            "begin_commit AS_NOT_READY",
            TeardropFault::BeginCommit(ApiStatusCode::AsNotReady),
            "AS_NOT_READY",
            vec!["BeginCommit"],
        ),
    ] {
        let (server, writes) = spawn_teardrop_kicad(&board, fault);
        let (is_error, body, reports) =
            served_call(server.address(), "set_teardrop_settings", edit_args.clone()).await;
        assert!(is_error, "{label}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{label}: {body}");
        assert_eq!(
            body["recovery"]["evidence"]["status"], expected_status,
            "{label}: {body}"
        );
        assert_eq!(
            body["recovery"]["mutation_outcome"], "none",
            "{label}: {body}"
        );
        assert_eq!(body["recovery"]["retry_safe"], true, "{label}: {body}");
        assert_eq!(*writes.lock().unwrap(), allowed_writes, "{label}");
        assert!(reports.is_empty(), "{label}: {reports:?}");
    }

    // 3. No-op set_teardrop_settings (edits is empty) with refill_zones: true
    //    when RefillZones itself returns AS_BUSY / AS_NOT_READY -> plan_blocked, 0 reports.
    let noop_refill_args = json!({
        "board": board,
        "targets": { "vias": [TEARDROP_VIA] },
        "settings": { "enabled": true, "best_length_ratio": 0.6 },
        "refill_zones": true
    });
    for (status, expected_status) in [
        (ApiStatusCode::AsBusy, "AS_BUSY"),
        (ApiStatusCode::AsNotReady, "AS_NOT_READY"),
    ] {
        let (server, writes) = spawn_teardrop_kicad(&board, TeardropFault::Refill(status));
        let (is_error, body, reports) = served_call(
            server.address(),
            "set_teardrop_settings",
            noop_refill_args.clone(),
        )
        .await;
        assert!(is_error, "noop refill {status:?}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{status:?}: {body}");
        assert_eq!(
            body["recovery"]["evidence"]["status"], expected_status,
            "{status:?}: {body}"
        );
        assert_eq!(
            body["recovery"]["mutation_outcome"], "none",
            "{status:?}: {body}"
        );
        assert_eq!(body["recovery"]["retry_safe"], true, "{status:?}: {body}");
        assert_eq!(*writes.lock().unwrap(), ["RefillZones"]);
        assert!(reports.is_empty(), "{status:?}: {reports:?}");
    }

    // 4. Contrast A: set_teardrop_settings WITH an edit + refill_zones: true when
    //    RefillZones returns AS_BUSY after EndCommit -> STILL mutation_outcome_uncertain + reported.
    let mut edit_refill_args = edit_args;
    edit_refill_args["refill_zones"] = json!(true);
    let (server, writes) = spawn_teardrop_kicad(
        &board,
        TeardropFault::RefillAfterEdit(ApiStatusCode::AsBusy),
    );
    let (is_error, body, reports) = served_call(
        server.address(),
        "set_teardrop_settings",
        edit_refill_args.clone(),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["applied"]["settings_source"], "ipc_readback", "{body}");
    assert_eq!(
        *writes.lock().unwrap(),
        ["BeginCommit", "UpdateItems", "EndCommit", "RefillZones"]
    );
    assert_eq!(reports.len(), 1, "{body}");

    // 5. Contrast B: no-op set_teardrop_settings + refill_zones: true when
    //    RefillZones returns AS_OK and the subsequent zone read returns AS_BUSY
    //    -> STILL mutation_outcome_uncertain + reported.
    let (server, writes) = spawn_teardrop_kicad(
        &board,
        TeardropFault::ZoneReadAfterRefill(ApiStatusCode::AsBusy),
    );
    let (is_error, body, reports) =
        served_call(server.address(), "set_teardrop_settings", noop_refill_args).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(*writes.lock().unwrap(), ["RefillZones"]);
    assert_eq!(reports.len(), 1, "{body}");

    // 6. Contrast C: set_teardrop_settings WITH an edit where EndCommit errors
    //    (leaving accepted_change unset) and readback recovers Applied, then
    //    RefillZones returns AS_BUSY -> STILL mutation_outcome_uncertain + reported.
    let (server, writes) = spawn_teardrop_kicad(
        &board,
        TeardropFault::RefillAfterErroredEndCommit(ApiStatusCode::AsBusy),
    );
    let (is_error, body, reports) =
        served_call(server.address(), "set_teardrop_settings", edit_refill_args).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["applied"]["settings_source"], "ipc_readback", "{body}");
    assert_eq!(
        *writes.lock().unwrap(),
        [
            "BeginCommit",
            "UpdateItems",
            "EndCommit",
            "EndCommit",
            "RefillZones"
        ]
    );
    assert_eq!(reports.len(), 1, "{body}");
}
