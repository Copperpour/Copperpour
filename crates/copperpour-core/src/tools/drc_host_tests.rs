//! Served DRC checks require both PCB tools and the full readiness and issue reporting catalogue.
use super::cli;
use crate::hex::sha256_hex;
use crate::{mcp::handler::McpHandler, test_support::MockIpcServer, tools::ServerConfig};
use copperpour_ipc::proto::kiapi;
use prost::Message;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::{path::Path, time::Duration};

const OLD: &str = include_str!("../../tests/fixtures/drc_ownership_j1.kicad_pcb");
const LIVE: &str = include_str!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb");

fn response(message: Option<prost_types::Any>, busy: bool) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: if busy {
                kiapi::common::ApiStatusCode::AsBusy
            } else {
                kiapi::common::ApiStatusCode::AsOk
            } as i32,
            error_message: String::new(),
        }),
        header: None,
        message,
    }
}

fn packed(message: impl Message, name: &str) -> Option<prost_types::Any> {
    Some(prost_types::Any {
        type_url: format!("type.googleapis.com/{name}"),
        value: message.encode_to_vec(),
    })
}

async fn call(tool: &str, board: &Path, address: &str, executable: &Path, extra: Value) -> Value {
    let handler = handler(address, executable).await;
    call_served(&handler, tool, board, extra).await
}

async fn handler(address: &str, executable: &Path) -> McpHandler {
    McpHandler::new(ServerConfig {
        kicad_cli: executable.display().to_string(),
        kicad_binary: String::new(),
        ipc_address: address.into(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: false,
    })
    .await
    .unwrap()
}

async fn call_served(handler: &McpHandler, tool: &str, board: &Path, extra: Value) -> Value {
    let mut args = json!({"board": board.display().to_string()});
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let result = handler
        .handle_message(json!({"jsonrpc":"2.0", "id":408,
        "method":"tools/call", "params":{"name":tool,"arguments":args}}))
        .await
        .unwrap()
        .result
        .unwrap();
    let mut body: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    body["isError"] = result["isError"].clone();
    body
}

fn cli_fixture(dir: &Path, _board: &Path) -> std::path::PathBuf {
    let report_fixture = dir.join("fixture-report.json");
    std::fs::write(
        &report_fixture,
        r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
    )
    .unwrap();
    let fixture_path = report_fixture.display();
    let stderr = dir.join("fixture-stderr.txt");
    let stderr = stderr.display();
    cli::test_support::write_script(
        dir,
        "drc-probe",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
             cp '{fixture_path}' \"$out\"\n\
             cp \"$last\" \"$last.observed\"\n\
             if [ -f '{stderr}' ]; then cat '{stderr}' >&2; fi\n\
             printf '%s\\n' \"$@\" > \"$last.cli-args\"\nexit 0\n"
        ),
        &format!(
            "@echo off\r\nset prev=\r\nset refill=\r\n:loop\r\nif \"%~1\"==\"\" goto done\r\nif \"%prev%\"==\"--output\" set out=%~1\r\nif \"%~1\"==\"--refill-zones\" set refill=--refill-zones\r\nset prev=%~1\r\nset last=%~1\r\nshift\r\ngoto loop\r\n:done\r\ncopy /y \"{fixture_path}\" \"%out%\" >nul\r\ncopy /y \"%last%\" \"%last%.observed\" >nul\r\nif exist \"{stderr}\" type \"{stderr}\" 1>&2\r\necho %refill%> \"%last%.cli-args\"\r\nexit /b 0\r\n"
        ),
    )
}

fn mock(board: &Path, commands: Arc<Mutex<Vec<String>>>, mode: &'static str) -> MockIpcServer {
    let path = board.to_path_buf();
    let busy = Arc::new(Mutex::new(false));
    MockIpcServer::spawn("drc-sync", move |request| {
        let command = request.message.unwrap();
        let name = command.type_url.rsplit('/').next().unwrap().to_string();
        commands.lock().unwrap().push(name.clone());
        if mode == "binding-busy" && name == "kiapi.common.commands.GetOpenDocuments" {
            return response(None, true);
        }
        if mode == "no-pcb-editor" && name == "kiapi.common.commands.GetOpenDocuments" {
            return kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsUnhandled as i32,
                    error_message: "No PCB editor serves this command".into(),
                }),
                ..Default::default()
            };
        }
        // Like KiCad 10.0.8: GetOpenDocuments never reports AS_BUSY, the
        // item reads (and saves) do. The readiness probe must see this.
        if *busy.lock().unwrap() && name == "kiapi.common.commands.GetItems" {
            if mode == "readiness-fail" {
                let mut rejected = response(None, false);
                rejected.status.as_mut().unwrap().status =
                    kiapi::common::ApiStatusCode::AsBadRequest as i32;
                return rejected;
            }
            if mode != "busy-forever" {
                *busy.lock().unwrap() = false;
            }
            return response(None, true);
        }
        let document = |filename: &str| kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    filename.into(),
                ),
            ),
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: "clock".into(),
                path: path.parent().unwrap().display().to_string(),
            }),
        };
        match name.as_str() {
            "kiapi.common.commands.GetOpenDocuments" => response(
                packed(
                    kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: if mode == "wrong" {
                            vec![document("other.kicad_pcb")]
                        } else {
                            vec![
                                document("other.kicad_pcb"),
                                document(path.file_name().unwrap().to_str().unwrap()),
                            ]
                        },
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                ),
                false,
            ),
            "kiapi.common.commands.GetItems" => response(
                packed(
                    kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: vec![],
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ),
                false,
            ),
            "kiapi.board.commands.RefillZones" => {
                let cmd =
                    kiapi::board::commands::RefillZones::decode(command.value.as_slice()).unwrap();
                assert_eq!(
                    cmd.board.unwrap(),
                    document(path.file_name().unwrap().to_str().unwrap())
                );
                if mode == "refill-busy" {
                    return response(None, true);
                }
                if mode == "refill-fail" {
                    let mut rejected = response(None, false);
                    rejected.status.as_mut().unwrap().status =
                        kiapi::common::ApiStatusCode::AsBadRequest as i32;
                    return rejected;
                }
                *busy.lock().unwrap() = mode != "save-fail";
                response(None, false)
            }
            "kiapi.common.commands.SaveDocument" => {
                let cmd = kiapi::common::commands::SaveDocument::decode(command.value.as_slice())
                    .unwrap();
                assert_eq!(
                    cmd.document.unwrap(),
                    document(path.file_name().unwrap().to_str().unwrap())
                );
                if mode == "save-fail" {
                    let mut rejected = response(None, false);
                    rejected.status.as_mut().unwrap().status =
                        kiapi::common::ApiStatusCode::AsBadRequest as i32;
                    rejected
                } else if mode == "save-busy" {
                    response(None, true)
                } else {
                    if mode != "stale" {
                        std::fs::write(&path, LIVE).unwrap();
                    }
                    if mode == "report-fail" {
                        let report = path.with_extension("report");
                        if !report.exists() {
                            std::fs::create_dir(report).unwrap();
                        }
                    }
                    response(None, false)
                }
            }
            "kiapi.common.commands.SaveDocumentToString" => {
                let request =
                    kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice())
                        .unwrap();
                let asked_document = document(path.file_name().unwrap().to_str().unwrap());
                assert_eq!(request.document, Some(asked_document.clone()));
                response(
                    packed(
                        kiapi::common::commands::SavedDocumentResponse {
                            contents: LIVE.into(),
                            document: Some(asked_document),
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    ),
                    false,
                )
            }
            _ => panic!("unexpected IPC command: {name}"),
        }
    })
}

fn drc_rule_report() -> Value {
    let row = |severity: &str, rule: &str| json!({"severity":severity,"type":rule,"description":rule,"items":[]});
    let mut violations = vec![row("error", "clearance"); 4];
    violations.extend([row("warning", "clearance"), row("info", "info_rule")]);
    json!({"violations":violations,
        "unconnected_items":[row("error","unconnected"),row("warning","clearance")],
        "schematic_parity":[row("warning","parity"),row("error","clearance")]})
}

#[tokio::test]
async fn drc_rule_summary_counts_every_selected_category_before_the_display_limit() {
    for limit in [0, 1, 50] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(
            dir.path().join("fixture-report.json"),
            drc_rule_report().to_string(),
        )
        .unwrap();
        let body = call("run_drc", &board, "", &executable, json!({"limit":limit})).await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(
            body["by_rule"],
            json!({"clearance":{"errors":5,"warnings":2},"unconnected":{"errors":1,"warnings":0},"parity":{"errors":0,"warnings":1}})
        );
        assert_eq!(body["rules_filter"], Value::Null);
        assert_eq!(body["errors"], 6);
        assert_eq!(body["warnings"], 3);
        assert_eq!(body["filtered_count"], 9);
        assert_eq!(body["shown"], limit.min(9));
        assert_eq!(body["truncated"], limit < 9);
        assert_eq!(body["total_violations"], 10);
        assert_eq!(body["design_rule_violations"], 6);
        assert_eq!(body["unconnected_items"], 2);
        assert_eq!(body["schematic_parity"], 2);
        if limit > 0 {
            assert_eq!(body["violations"][0]["rule"], "clearance");
        }
    }
}

/// The `drc` summaries of the two readiness tools for the same board and
/// stand-in kicad-cli.
async fn readiness_drc_summaries(board: &Path, executable: &Path) -> [(&'static str, Value); 2] {
    let schematic = board.with_file_name("review.kicad_sch");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
        &schematic,
    )
    .unwrap();
    let review = json!({"schematic": schematic.display().to_string()});
    let validate = call(
        "validate_for_manufacturing",
        board,
        "",
        executable,
        json!({}),
    )
    .await;
    let review = call("run_design_review", board, "", executable, review).await;
    assert_eq!(validate["isError"], false, "{validate}");
    assert_eq!(review["isError"], false, "{review}");
    [
        ("validate_for_manufacturing", validate["drc"].clone()),
        ("run_design_review", review["design_review"]["drc"].clone()),
    ]
}

/// A check set to ignore is not run, so it never appears among the
/// findings. The summary names the checks KiCad's report lists as
/// ignored, and says null, not "none", for a report without that list.
/// The readiness tools carry the same list in their `drc` summaries.
#[tokio::test]
async fn drc_and_readiness_tools_name_the_checks_the_report_ignored() {
    // Not in alphabetical order: the keys keep KiCad's order.
    let ignored = json!([
        {"key": "silk_overlap", "description": "Silkscreen overlap"},
        {"key": "silk_edge_clearance", "description": "Silkscreen clipped by board edge"}
    ]);
    for (listed, expected) in [
        (
            Some(ignored),
            json!(["silk_overlap", "silk_edge_clearance"]),
        ),
        (Some(json!([])), json!([])),
        (None, Value::Null),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let mut report = drc_rule_report();
        if let Some(listed) = listed {
            report["ignored_checks"] = listed;
        }
        std::fs::write(dir.path().join("fixture-report.json"), report.to_string()).unwrap();

        for tool in ["run_drc", "get_drc_violations"] {
            let body = call(tool, &board, "", &executable, json!({})).await;
            assert_eq!(body["isError"], false, "{tool}: {body}");
            assert_eq!(body["ignored_checks"], expected, "{tool}: {body}");
            assert_eq!(body["outcome"]["status"], "complete", "{tool}: {body}");
            assert_eq!(body["outcome"]["completed"], 3, "{tool}: {body}");
        }
        for (tool, drc) in readiness_drc_summaries(&board, &executable).await {
            assert_eq!(drc.get("ignored_checks"), Some(&expected), "{tool}: {drc}");
            assert_eq!(
                drc.get("ignored_checks_diagnostic"),
                Some(&Value::Null),
                "{tool}: {drc}"
            );
        }
    }
}

/// KiCad 10.0.6 and later keep at most 199 violations of a check, 499 of
/// `clearance` and of `unconnected_items`. Both tools name each rule whose
/// count reached or passed its limit, with that count, whatever the
/// severity, rule and display filters; a rule one short of its limit is not
/// named. The first report is KiCad 10.0.8's, stopped at 199
/// `silk_overlap`.
#[tokio::test]
async fn drc_tools_name_the_rules_whose_count_reached_kicads_limit() {
    let row = |severity: &str, rule: &str| json!({"severity":severity,"type":rule,"description":rule,"items":[]});
    let rows = |severity: &str, rule: &str, count: usize| vec![row(severity, rule); count];
    let capped = |clearance: usize, unconnected: usize| {
        let mut violations = rows("warning", "via_dangling", 100);
        violations.extend(rows("error", "via_dangling", 99));
        violations.extend(rows("warning", "silk_overlap", 198));
        violations.extend(rows("error", "clearance", clearance));
        // KiCad before 10.0.6 can record past the limit.
        violations.extend(rows("error", "courtyards_overlap", 205));
        json!({"violations": violations,
            "unconnected_items": rows("error", "unconnected_items", unconnected),
            "schematic_parity": []})
    };
    let kicad: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/drc_report_at_limit_kicad10.json"
    ))
    .unwrap();
    for (report, expected) in [
        (kicad, json!({"silk_overlap": 199})),
        (
            capped(498, 499),
            json!({"courtyards_overlap": 205, "unconnected_items": 499, "via_dangling": 199}),
        ),
        (
            capped(499, 498),
            json!({"clearance": 499, "courtyards_overlap": 205, "via_dangling": 199}),
        ),
        (drc_rule_report(), json!({})),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(dir.path().join("fixture-report.json"), report.to_string()).unwrap();
        for (tool, extra) in [
            ("run_drc", json!({})),
            (
                "run_drc",
                json!({"severity": "error", "rules": ["silk_overlap"], "limit": 0}),
            ),
            ("get_drc_violations", json!({})),
            (
                "get_drc_violations",
                json!({"severity": "error", "limit": 0}),
            ),
        ] {
            let body = call(tool, &board, "", &executable, extra.clone()).await;
            assert_eq!(body["isError"], false, "{tool} {extra}: {body}");
            assert_eq!(
                body["rules_at_kicad_limit"], expected,
                "{tool} {extra}: {body}"
            );
        }
    }
}

#[tokio::test]
async fn drc_rule_filter_selects_exact_names_and_preserves_the_complete_report() {
    for (extra, expected, count, errors, warnings, filter) in [
        (
            json!({"rules":["parity"]}),
            json!({"parity":{"errors":0,"warnings":1}}),
            1,
            0,
            1,
            json!(["parity"]),
        ),
        (
            json!({"rules":["unconnected","clearance","clearance"]}),
            json!({"clearance":{"errors":5,"warnings":2},"unconnected":{"errors":1,"warnings":0}}),
            8,
            6,
            2,
            json!(["clearance", "unconnected"]),
        ),
        (
            json!({"rules":["clearance"],"severity":"error"}),
            json!({"clearance":{"errors":5,"warnings":0}}),
            5,
            5,
            0,
            json!(["clearance"]),
        ),
        (json!({"rules":[]}), json!({}), 0, 0, 0, json!([])),
        (
            json!({"rules":["CLEARANCE"]}),
            json!({}),
            0,
            0,
            0,
            json!(["CLEARANCE"]),
        ),
        (
            json!({"rules":["info_rule"]}),
            json!({}),
            0,
            0,
            0,
            json!(["info_rule"]),
        ),
        (
            json!({"rules":["info_rule"],"severity":"info"}),
            json!({"info_rule":{"errors":0,"warnings":0}}),
            1,
            0,
            0,
            json!(["info_rule"]),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(
            dir.path().join("fixture-report.json"),
            drc_rule_report().to_string(),
        )
        .unwrap();
        let output = dir.path().join("reports/full.json");
        let mut args = extra;
        args["limit"] = json!(1);
        args["output"] = json!(output);
        let body = call("run_drc", &board, "", &executable, args).await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(body["by_rule"], expected, "{body}");
        assert_eq!(body["rules_filter"], filter);
        assert_eq!(body["filtered_count"], count);
        assert_eq!(body["errors"], errors);
        assert_eq!(body["warnings"], warnings);
        assert_eq!(body["shown"], count.min(1));
        assert_eq!(body["truncated"], count > 1);
        let rows = body["violations"].as_array().unwrap();
        assert_eq!(rows.len(), count.min(1) as usize);
        for row in rows {
            assert!(filter.as_array().unwrap().contains(&row["rule"]));
        }
        assert_eq!(body["total_violations"], 10);
        assert_eq!(body["design_rule_violations"], 6);
        assert_eq!(body["unconnected_items"], 2);
        assert_eq!(body["schematic_parity"], 2);
        assert!(
            board.with_extension("kicad_pcb.observed").exists(),
            "even an empty filter runs DRC"
        );
        let report: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
        assert_eq!(report["violations"].as_array().unwrap().len(), 6);
        assert_eq!(report["unconnected_items"].as_array().unwrap().len(), 2);
        assert_eq!(report["schematic_parity"].as_array().unwrap().len(), 2);
        assert!(
            report["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["severity"] == "info")
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    }
}

#[tokio::test]
async fn drc_rule_summary_obeys_severity_even_when_info_is_not_an_error_or_warning() {
    for (severity, expected, count, warnings) in [
        (
            "error",
            json!({"clearance":{"errors":5,"warnings":0},"unconnected":{"errors":1,"warnings":0}}),
            6,
            0,
        ),
        (
            "info",
            json!({"clearance":{"errors":5,"warnings":2},"unconnected":{"errors":1,"warnings":0},"parity":{"errors":0,"warnings":1},"info_rule":{"errors":0,"warnings":0}}),
            10,
            3,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(
            dir.path().join("fixture-report.json"),
            drc_rule_report().to_string(),
        )
        .unwrap();
        let body = call(
            "run_drc",
            &board,
            "",
            &executable,
            json!({"severity":severity,"limit":0}),
        )
        .await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(body["by_rule"], expected);
        assert_eq!(body["filtered_count"], count);
        assert_eq!(body["errors"], 6);
        assert_eq!(body["warnings"], warnings);
    }
}

#[tokio::test]
async fn drc_rule_summary_empty_evidence_keeps_missing_categories_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("clock.kicad_pcb");
    std::fs::write(&board, OLD).unwrap();
    let executable = cli_fixture(dir.path(), &board);
    std::fs::write(
        dir.path().join("fixture-report.json"),
        r#"{"violations":[]}"#,
    )
    .unwrap();
    let body = call("run_drc", &board, "", &executable, json!({"limit":0})).await;
    assert_eq!(body["isError"], false, "{body}");
    assert_eq!(body["by_rule"], json!({}));
    assert_eq!(body["filtered_count"], 0);
    assert_eq!(body["shown"], 0);
    assert_eq!(body["truncated"], false);
    assert!(body["unconnected_items"].is_null());
    assert!(body["schematic_parity"].is_null());
    assert_eq!(
        body["categories_not_reported"],
        json!(["unconnected_items", "schematic_parity"])
    );
}

#[tokio::test]
async fn drc_rules_bad_schema_inputs_refuse_before_cli_or_report_work() {
    for value in [
        json!(null),
        json!("clearance"),
        json!(1),
        json!(false),
        json!(["clearance", 1]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let output = dir.path().join("reports/full.json");
        let body = call(
            "run_drc",
            &board,
            "",
            &executable,
            json!({"rules":value,"output":output,"sync_live_board":true}),
        )
        .await;
        assert_eq!(body["isError"], true, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert!(
            body["error"]["field"]
                .as_str()
                .unwrap()
                .starts_with("rules")
        );
        assert!(!board.with_extension("kicad_pcb.observed").exists());
        assert!(!output.exists());
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    }
}

#[tokio::test]
#[ignore = "requires kicad-cli; checks only a disposable native board copy"]
async fn drc_rule_native_summary_and_filter_keep_full_report_and_source() {
    let executable = std::path::PathBuf::from(
        crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
    );
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("clock.kicad_pcb");
    std::fs::write(&board, OLD).unwrap();
    let first_output = dir.path().join("all.json");
    let all = call(
        "run_drc",
        &board,
        "",
        &executable,
        json!({"limit":0,"output":first_output}),
    )
    .await;
    assert_eq!(all["isError"], false, "{all}");
    assert_eq!(all["shown"], 0);
    let map = all["by_rule"].as_object().unwrap();
    assert!(!map.is_empty(), "native fixture has violations");
    let (rule, counts) = map.iter().next().unwrap();
    let selected_output = dir.path().join("selected.json");
    let selected = call(
        "run_drc",
        &board,
        "",
        &executable,
        json!({"limit":1,"rules":[rule],"output":selected_output}),
    )
    .await;
    assert_eq!(selected["isError"], false, "{selected}");
    assert_eq!(selected["by_rule"], json!({(rule):counts}));
    assert_eq!(
        selected["filtered_count"].as_u64().unwrap(),
        counts["errors"].as_u64().unwrap() + counts["warnings"].as_u64().unwrap()
    );
    assert_eq!(selected["violations"][0]["rule"], rule.as_str());
    for key in [
        "total_violations",
        "design_rule_violations",
        "unconnected_items",
        "schematic_parity",
    ] {
        assert_eq!(selected[key], all[key], "{key}");
    }
    let first: Value = serde_json::from_slice(&std::fs::read(first_output).unwrap()).unwrap();
    let second: Value = serde_json::from_slice(&std::fs::read(selected_output).unwrap()).unwrap();
    for key in ["violations", "unconnected_items", "schematic_parity"] {
        assert_eq!(first[key], second[key], "{key}");
    }
    assert_eq!(std::fs::read_to_string(board).unwrap(), OLD);
}

#[tokio::test]
async fn bounded_drc_preserves_all_counts_categories_and_full_report() {
    for tool in ["run_drc", "get_drc_violations"] {
        for (extra, shown, truncated) in [
            (json!({}), 50, true),
            (json!({"limit": 1}), 1, true),
            (json!({"limit": 1.0}), 1, true),
            (json!({"limit": 0}), 0, true),
            (json!({"limit": 52}), 52, false),
            (json!({"limit": 100}), 52, false),
            (json!({"limit": 53, "severity": "info"}), 53, false),
            (json!({"limit": 1, "severity": "error"}), 1, true),
            (json!({"limit": 1, "severity": "info"}), 1, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            // Generated report rows test presentation, not KiCad geometry.
            let row = |severity: &str, name: &str| {
                json!({
                    "severity": severity, "type": name, "description": name, "items": []
                })
            };
            let raw = json!({
                "violations": (0..50).map(|i| row("error", &format!("rule_{i}"))).collect::<Vec<_>>(),
                "unconnected_items": [row("warning", "unconnected")],
                "schematic_parity": [row("error", "parity"), row("info", "detail")]
            });
            std::fs::write(dir.path().join("fixture-report.json"), raw.to_string()).unwrap();
            let output = dir.path().join("reports/full.json");
            let mut args = extra;
            args["output"] = json!(output);
            let body = call(tool, &board, "", &executable, args.clone()).await;
            assert_eq!(body["isError"], false, "{body}");
            assert_eq!(body["shown"], shown, "{body}");
            assert_eq!(body["truncated"], truncated);
            let rows = body["violations"].as_array().unwrap();
            assert_eq!(rows.len(), shown);
            if shown > 0 {
                assert_eq!(rows[0]["rule"], "rule_0");
            }
            if shown >= 52 {
                assert_eq!(rows[50]["rule"], "unconnected");
                assert_eq!(rows[51]["rule"], "parity");
            }
            if shown == 53 {
                assert_eq!(rows[52]["rule"], "detail");
            }
            let expected_filtered = match args["severity"].as_str() {
                Some("error") => 51,
                Some("info") => 53,
                _ => 52,
            };
            assert_eq!(body["filtered_count"], expected_filtered);
            assert_eq!(
                body[if tool == "run_drc" {
                    "total_violations"
                } else {
                    "total"
                }],
                53
            );
            assert_eq!(body["design_rule_violations"], 50);
            assert_eq!(body["unconnected_items"], 1);
            assert_eq!(body["schematic_parity"], 2);
            assert_eq!(body["categories_not_reported"], json!([]));
            assert_eq!(body["source"], "saved_file");
            if tool == "run_drc" {
                assert_eq!(body["errors"], 51);
                assert_eq!(
                    body["warnings"],
                    if args["severity"] == "error" { 0 } else { 1 }
                );
            }
            let report: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
            assert_eq!(report["violations"].as_array().unwrap().len(), 50);
            assert_eq!(report["unconnected_items"].as_array().unwrap().len(), 1);
            assert_eq!(report["schematic_parity"].as_array().unwrap().len(), 2);
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
    }
}

#[tokio::test]
#[ignore = "requires kicad-cli; operates only on a disposable native fixture copy"]
async fn bounded_drc_native_cli_preserves_complete_report_and_ownership() {
    let executable = std::path::PathBuf::from(
        crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
    );
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let output = dir.path().join("report.json");
        let body = call(
            tool,
            &board,
            "",
            &executable,
            json!({"limit":1, "output":output}),
        )
        .await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(body["shown"], 1, "{body}");
        assert_eq!(body["truncated"], true);
        assert!(body["filtered_count"].as_u64().unwrap() > 1);
        let report: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
        let rows: Vec<_> = ["violations", "unconnected_items", "schematic_parity"]
            .into_iter()
            .filter_map(|key| report[key].as_array())
            .flatten()
            .collect();
        assert_eq!(
            rows.len() as u64,
            body[if tool == "run_drc" {
                "total_violations"
            } else {
                "total"
            }]
            .as_u64()
            .unwrap()
        );
        let first = &body["violations"][0];
        assert!(!first["items"].as_array().unwrap().is_empty());
        assert!(!first["items"][0]["ownership_status"].is_null(), "{first}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    }
}

#[tokio::test]
async fn bounded_drc_empty_or_missing_categories_are_not_truncated() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(
            dir.path().join("fixture-report.json"),
            r#"{"violations":[]}"#,
        )
        .unwrap();
        let body = call(tool, &board, "", &executable, json!({"limit": 0})).await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(body["shown"], 0);
        assert_eq!(body["truncated"], false);
        assert_eq!(body["filtered_count"], 0);
        assert!(body["unconnected_items"].is_null());
        assert!(body["schematic_parity"].is_null());
        assert_eq!(
            body["categories_not_reported"],
            json!(["unconnected_items", "schematic_parity"])
        );
        assert_eq!(body["outcome"]["status"], "partial", "{body}");
        assert_eq!(body["outcome"]["requested"], 3, "{body}");
        assert_eq!(body["outcome"]["completed"], 1, "{body}");
        assert_eq!(body["outcome"]["failed"], 2, "{body}");
    }
}

#[tokio::test]
async fn served_drc_synchronizes_exact_board_and_waits_before_save() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "ok");
        let result = call(
            tool,
            &board,
            server.address(),
            &executable,
            json!({"sync_live_board":true,"refill_zones":true}),
        )
        .await;
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(result["source"], "saved_file");
        assert_eq!(result["live_board_synced"], true);
        assert_eq!(result["zone_refill_source"], "ipc");
        assert_eq!(result["sources"]["board"], "saved_board");
        assert_eq!(result["sources"]["drc"], "kicad_cli");
        assert_eq!(
            result["source_evidence"]["reason"],
            "live_board_saved_for_drc"
        );
        assert_eq!(
            std::fs::read_to_string(board.with_extension("kicad_pcb.observed")).unwrap(),
            LIVE
        );
        assert_snapshot_hash_matches_cli_input(&result, &board);
        assert!(!cli_refilled(&board));
        let seen = commands.lock().unwrap();
        let fill = seen
            .iter()
            .position(|s| s.ends_with("RefillZones"))
            .unwrap();
        let save = seen
            .iter()
            .position(|s| s.ends_with("SaveDocument"))
            .unwrap();
        assert!(
            save > fill + 2,
            "refill must be followed by busy/readiness observations: {seen:?}"
        );
        assert_eq!(
            seen.iter().filter(|s| s.ends_with("RefillZones")).count(),
            1
        );
        assert_eq!(
            seen.iter().filter(|s| s.ends_with("SaveDocument")).count(),
            1
        );
    }
}

#[tokio::test]
async fn served_drc_refuses_wrong_target_save_failure_and_unproven_snapshot_before_cli() {
    for tool in ["run_drc", "get_drc_violations"] {
        for mode in [
            "wrong",
            "refill-fail",
            "readiness-fail",
            "save-fail",
            "stale",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), mode);
            let result = call(
                tool,
                &board,
                server.address(),
                &executable,
                json!({"sync_live_board":true,"refill_zones": matches!(mode, "refill-fail" | "readiness-fail" | "save-fail")}),
            )
            .await;
            assert_eq!(result["isError"], true, "{mode}: {result}");
            assert!(!board.with_extension("kicad_pcb.observed").exists());
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            if mode == "wrong" {
                assert_eq!(result["outcome"]["status"], "failed", "{result}");
                assert_eq!(result["outcome"]["retry"]["safe"], true, "{result}");
                assert!(
                    !commands
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|s| s.ends_with("SaveDocument"))
                );
            } else {
                assert_eq!(result["outcome"]["status"], "uncertain", "{result}");
                assert_eq!(result["outcome"]["retry"]["safe"], false, "{result}");
            }
            if matches!(mode, "readiness-fail" | "save-fail") {
                assert_eq!(result["zone_refill_requested"], true, "{result}");
                assert!(result.get("zones_refilled").is_none(), "{result}");
                assert!(result.get("live_board_synced").is_none(), "{result}");
                let commands = commands.lock().unwrap();
                assert_eq!(
                    commands
                        .iter()
                        .filter(|s| s.ends_with("RefillZones"))
                        .count(),
                    1
                );
                assert_eq!(
                    commands
                        .iter()
                        .filter(|s| s.ends_with("SaveDocument"))
                        .count(),
                    usize::from(mode == "save-fail")
                );
            }
        }
    }
}

#[tokio::test]
async fn served_drc_reports_that_cli_did_not_start_without_a_pcb_editor() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("clock.kicad_pcb");
    std::fs::write(&board, OLD).unwrap();
    let executable = cli_fixture(dir.path(), &board);
    let commands = Arc::new(Mutex::new(Vec::new()));
    let server = mock(&board, commands.clone(), "no-pcb-editor");
    let result = call(
        "run_drc",
        &board,
        server.address(),
        &executable,
        json!({"sync_live_board":true,"refill_zones":true}),
    )
    .await;

    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["error"]["kind"], "editor_unavailable", "{result}");
    assert_eq!(
        result["recovery"]["cause"], "no_pcb_editor_at_endpoint",
        "{result}"
    );
    assert_eq!(result["recovery"]["mutation_outcome"], "none", "{result}");
    assert_eq!(
        *commands.lock().unwrap(),
        ["kiapi.common.commands.GetOpenDocuments"]
    );
    assert!(!board.with_extension("kicad_pcb.observed").exists());
    assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("CLI DRC was not started."),
        "{result}"
    );
}

#[tokio::test]
async fn served_file_only_drc_does_not_require_ipc_or_save() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let root = board.with_extension("kicad_sch");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
            &root,
        )
        .unwrap();
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "ok");
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(dir.path().join("~clock.kicad_pcb.lck"), "{}").unwrap();
        let output = dir.path().join("saved-report.json");
        let default = call(tool, &board, server.address(), &executable, json!({})).await;
        assert_eq!(default["isError"], false, "{default}");
        assert_eq!(default["live_board_synced"], false, "{default}");
        assert_eq!(default["zones_refilled"], false, "{default}");
        assert!(!cli_refilled(&board));
        assert!(commands.lock().unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        let result = call(
            tool,
            &board,
            server.address(),
            &executable,
            json!({"output":output,"refill_zones":true}),
        )
        .await;
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(result["live_board_synced"], false);
        assert_eq!(result["zone_refill_source"], "kicad_cli");
        assert!(cli_refilled(&board));
        assert!(commands.lock().unwrap().is_empty());
        assert_eq!(
            result["sources"],
            json!({"board":"saved_board","drc":"kicad_cli","schematic":"saved_schematic"})
        );
        assert_eq!(result["source_evidence"]["schematic"]["root"], json!(root));
        assert_eq!(
            result["source_evidence"]["excludes_unsaved_editor_state"],
            true
        );
        assert_eq!(
            result["source_evidence"]["reason"],
            "saved_snapshot_only_with_editor_lock"
        );
        assert_snapshot_hash_matches_cli_input(&result, &board);
        let report: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
        assert_eq!(report["source_evidence"], result["source_evidence"]);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    }
}

fn assert_snapshot_hash_matches_cli_input(result: &Value, board: &Path) {
    let seen = std::fs::read(board.with_extension("kicad_pcb.observed")).unwrap();
    let hash = sha256_hex(&seen);
    assert_eq!(result["source_evidence"]["board_sha256"], hash, "{result}");
}

fn cli_refilled(board: &Path) -> bool {
    std::fs::read_to_string(board.with_extension("kicad_pcb.cli-args"))
        .unwrap()
        .lines()
        .any(|arg| arg.trim() == "--refill-zones")
}

/// `skip_creepage` end to end: the served `run_drc` hands kicad-cli the
/// board inside a view whose rules have no creepage, and says so.
#[cfg(unix)]
#[tokio::test]
async fn served_skip_creepage_checks_the_view_and_says_so() {
    const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 8mm))\n\t(constraint creepage (min 8mm)))\n";
    for skip in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        std::fs::write(board.with_extension("kicad_dru"), RULES).unwrap();
        // Records the board it was given and the rules beside it, then
        // writes an empty report where it was told to.
        let executable = cli::test_support::write_script(
            seen.path(),
            "drc-view-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 printf '%s' \"$last\" > '{seen}/board'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules'\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[{{\"severity\":\"warning\",\"type\":\"parity\",\"description\":\"parity\",\"items\":[]}}]}}' > \"$out\"\nexit 0\n",
                seen = seen.path().display()
            ),
            "@exit /b 1\r\n",
        );
        let result = call(
            "run_drc",
            &board,
            "",
            &executable,
            json!({"skip_creepage": skip}),
        )
        .await;
        assert_eq!(result["isError"], false, "{result}");
        let checked =
            std::path::PathBuf::from(std::fs::read_to_string(seen.path().join("board")).unwrap());
        let rules = std::fs::read_to_string(seen.path().join("rules")).unwrap();
        if skip {
            assert_eq!(result["creepage_skipped"], true, "{result}");
            assert_eq!(result["outcome"]["status"], "partial", "{result}");
            assert_eq!(result["outcome"]["failed"], 1, "{result}");
            assert_eq!(checked.file_name(), board.file_name());
            let view = checked.parent().unwrap();
            assert!(
                view.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("copperpour-drc-"),
                "kicad-cli must check the board inside the view: {}",
                checked.display()
            );
            assert!(!view.exists(), "the view is removed after the DRC");
            assert!(!rules.contains("creepage"), "{rules}");
            assert!(
                rules.contains("(constraint clearance (min 8mm)))"),
                "{rules}"
            );
        } else {
            assert_eq!(result["creepage_skipped"], false, "{result}");
            assert_eq!(result["outcome"]["status"], "complete", "{result}");
            assert_eq!(checked, board);
            assert_eq!(rules, RULES);
        }
        assert_eq!(
            std::fs::read_to_string(board.with_extension("kicad_dru")).unwrap(),
            RULES,
            "the project's rules are never written"
        );
    }
}

#[tokio::test]
async fn served_refill_waits_without_saving_and_refuses_wrong_board() {
    for mode in ["ok", "wrong"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), mode);
        let result = call(
            "refill_zones",
            &board,
            server.address(),
            Path::new(""),
            json!({}),
        )
        .await;
        assert_eq!(result["isError"], mode == "wrong", "{result}");
        let seen = commands.lock().unwrap();
        assert!(!seen.iter().any(|s| s.ends_with("SaveDocument")));
        if mode == "ok" {
            assert_eq!(result["zones_refilled"], true);
            assert_eq!(result["saved"], false);
        }
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    }
}

#[test]
fn readiness_deadline_does_not_replay_refill() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("clock.kicad_pcb");
    std::fs::write(&board, OLD).unwrap();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let server = mock(&board, commands.clone(), "busy-forever");
    let client = copperpour_ipc::KiCadIpcClient::new(server.address());
    client.find_open_board(&board).unwrap();
    client.refill_zones().unwrap();
    // One probe without a wait names no limit; a wait names the one it was given.
    let error = |timeout| format!("{:#}", client.wait_for_board_ready(timeout).unwrap_err());
    let once = error(Duration::ZERO);
    assert!(
        once.starts_with("board readiness could not be established: KiCad IPC error: "),
        "{once}"
    );
    let waited = error(Duration::from_millis(60));
    assert!(
        waited.starts_with(
            "board readiness could not be established: KiCad was still busy when the 60ms limit \
             ran out: KiCad IPC error: "
        ),
        "{waited}"
    );
    assert_eq!(
        commands
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.ends_with("RefillZones"))
            .count(),
        1
    );
}

#[tokio::test]
async fn served_drc_rejects_malformed_options_and_missing_ipc_without_writes() {
    for tool in ["run_drc", "get_drc_violations"] {
        for extra in [
            json!({"sync_live_board":"true"}),
            json!({"refill_zones":1}),
            json!({"sync_live_board":true}),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let result = call(tool, &board, "", &executable, extra).await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            assert!(!board.with_extension("kicad_pcb.observed").exists());
        }
    }
}

#[tokio::test]
async fn served_drc_does_not_accept_changed_source_or_cli_failure_after_save() {
    for tool in ["run_drc", "get_drc_violations"] {
        for fail in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            std::fs::write(board.with_extension("kicad_pcb.replacement"), OLD).unwrap();
            cli_fixture(dir.path(), &board);
            let executable = if fail {
                cli::test_support::write_script(
                    dir.path(),
                    "failing-drc",
                    // The exit code that is `malformed_file` without a save.
                    "#!/bin/sh\nexit 3\n",
                    "@exit /b 3\r\n",
                )
            } else {
                cli_that_replaces_board(dir.path())
            };
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), "ok");
            let result = call(
                tool,
                &board,
                server.address(),
                &executable,
                json!({"sync_live_board":true,"refill_zones":true}),
            )
            .await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "mutation_outcome_uncertain");
            assert_eq!(result["outcome"]["status"], "uncertain", "{result}");
            assert_eq!(
                result["last_verified_save"],
                json!({
                    "board": board,
                    "board_sha256": sha256_hex(LIVE.as_bytes()),
                    "zones_refilled": true,
                }),
                "{result}"
            );
            assert!(result.get("source_evidence").is_none(), "{result}");
            assert!(result.get("violations").is_none(), "{result}");
            assert_eq!(
                result["outcome"]["retry"]["scope"], "inspect_target",
                "{result}"
            );
            assert_eq!(
                result["error"]["operation"],
                if fail {
                    "drc_after_save"
                } else {
                    "verify_drc_source"
                }
            );
            assert_eq!(
                commands
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|s| s.ends_with("SaveDocument"))
                    .count(),
                1
            );
        }
    }
}

fn cli_that_replaces_board(dir: &Path) -> std::path::PathBuf {
    let fixture_path = dir.join("fixture-report.json");
    let fixture_path = fixture_path.display();
    cli::test_support::write_script(
        dir,
        "changing-drc",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
             cp '{fixture_path}' \"$out\"\n\
             cp \"$last.replacement\" \"$last\"\nexit 0\n"
        ),
        &format!(
            "@echo off\r\nset prev=\r\n:loop\r\nif \"%~1\"==\"\" goto done\r\nif \"%prev%\"==\"--output\" set out=%~1\r\nset prev=%~1\r\nset last=%~1\r\nshift\r\ngoto loop\r\n:done\r\ncopy /y \"{fixture_path}\" \"%out%\" >nul\r\ncopy /y \"%last%.replacement\" \"%last%\" >nul\r\nexit /b 0\r\n"
        ),
    )
}

#[tokio::test]
async fn saved_drc_refuses_to_publish_if_the_board_changes_during_the_check() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        let output = dir.path().join("report.json");
        std::fs::write(&board, OLD).unwrap();
        std::fs::write(board.with_extension("kicad_pcb.replacement"), LIVE).unwrap();
        cli_fixture(dir.path(), &board);
        let executable = cli_that_replaces_board(dir.path());
        let result = call(tool, &board, "", &executable, json!({"output":output})).await;

        assert_eq!(std::fs::read_to_string(&board).unwrap(), LIVE);
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "conflict", "{result}");
        assert_eq!(result["outcome"]["status"], "failed", "{result}");
        assert_eq!(result["outcome"]["source"], "unavailable", "{result}");
        assert!(result.get("source_evidence").is_none(), "{result}");
        assert!(!output.exists());
    }
}

#[cfg(feature = "issue-reporting")]
fn isolated_reporter(
    handler: &McpHandler,
    dir: &Path,
) -> Arc<crate::issue_reporting::IssueReporter> {
    use crate::issue_reporting::{IssueReporter, IssueReportingConfig};

    let reporter = Arc::new(IssueReporter::with_overrides(
        IssueReportingConfig {
            enabled: true,
            capture: true,
            automatic: false,
        },
        None,
        Some(dir.join("pending-reports")),
        None,
        None,
        "stdio".into(),
        None,
    ));
    handler.set_issue_reporter(reporter.clone());
    reporter
}

/// KiCad answering `AS_BUSY` to the refill or the save before either took
/// effect is `plan_blocked` and not reported (#1282). A save refused after
/// KiCad took the refill stays an uncertain, reported outcome.
#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn a_busy_kicad_blocks_the_refill_or_sync_before_any_change() {
    for (tool, mode, options, operation) in [
        (
            "refill_zones",
            "binding-busy",
            json!({}),
            Some("refill_zones"),
        ),
        (
            "refill_zones",
            "refill-busy",
            json!({}),
            Some("refill_zones"),
        ),
        (
            "get_drc_violations",
            "binding-busy",
            json!({"sync_live_board":true}),
            Some("synchronize_drc_source"),
        ),
        (
            "run_drc",
            "refill-busy",
            json!({"sync_live_board":true,"refill_zones":true}),
            Some("synchronize_drc_source"),
        ),
        (
            "run_drc",
            "save-busy",
            json!({"sync_live_board":true}),
            Some("synchronize_drc_source"),
        ),
        (
            "run_drc",
            "save-busy",
            json!({"sync_live_board":true,"refill_zones":true}),
            None,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let server = mock(&board, Arc::new(Mutex::new(Vec::new())), mode);
        let handler = handler(server.address(), &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());

        let result = call_served(&handler, tool, &board, options.clone()).await;

        assert_eq!(result["isError"], true, "{tool} {options}: {result}");
        match operation {
            Some(operation) => {
                assert_eq!(result["error"]["kind"], "plan_blocked", "{result}");
                assert_eq!(result["error"]["operation"], operation, "{result}");
                assert!(
                    result["message"]
                        .as_str()
                        .unwrap()
                        .starts_with("KiCad is busy (AS_BUSY), so nothing was applied: "),
                    "{result}"
                );
                assert_eq!(result["recovery"]["evidence"]["status"], "AS_BUSY");
                assert_eq!(result["recovery"]["mutation_outcome"], "none");
                assert!(reporter.list_pending().is_empty(), "{result}");
            }
            None => {
                assert_eq!(result["error"]["kind"], "mutation_outcome_uncertain");
                assert!(
                    result["error"]["reason"]
                        .as_str()
                        .unwrap()
                        .contains("AS_BUSY"),
                    "{result}"
                );
                assert_eq!(reporter.list_pending().len(), 1, "{result}");
            }
        }
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    }
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn served_drc_refusals_do_not_capture_reports_and_unexpected_failures_do() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        let replacement = board.with_extension("kicad_pcb.replacement");
        std::fs::write(&board, OLD).unwrap();
        std::fs::write(&replacement, OLD).unwrap();
        cli_fixture(dir.path(), &board);
        let executable = cli_that_replaces_board(dir.path());
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "ok");
        let handler = handler(server.address(), &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());
        assert!(reporter.list_pending().is_empty());

        let uncertain = call_served(
            &handler,
            tool,
            &board,
            json!({"sync_live_board":true,"refill_zones":true}),
        )
        .await;
        assert_eq!(uncertain["isError"], true, "{uncertain}");
        assert_eq!(uncertain["error"]["kind"], "mutation_outcome_uncertain");
        assert_eq!(uncertain["outcome"]["retry"]["scope"], "inspect_target");
        assert_eq!(
            uncertain["last_verified_save"]["board_sha256"],
            sha256_hex(LIVE.as_bytes())
        );
        assert_eq!(uncertain["last_verified_save"]["zones_refilled"], true);
        let captured = reporter.list_pending();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].count, 1);
        assert_eq!(captured[0].payload.tool.as_deref(), Some(tool));
        assert_eq!(
            captured[0].payload.error_kind.as_deref(),
            Some("mutation_outcome_uncertain")
        );

        let sidecar = board.with_extension("kicad_dru");
        let refused = call_served(&handler, tool, &board, json!({"output":sidecar})).await;
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(refused["error"]["kind"], "invalid_argument");
        assert_eq!(refused["error"]["field"], "output");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("No refill, save or CLI DRC")
        );
        assert!(!sidecar.exists());
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        assert_eq!(reporter.list_pending(), captured);

        let missing = dir.path().join("missing.kicad_pcb");
        let refused = call_served(&handler, tool, &missing, json!({})).await;
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(refused["error"]["kind"], "file_not_found");
        assert_eq!(
            refused["error"]["absolute_path"],
            copperpour_sexp::paths::display_path(&missing)
        );
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("Board not found")
        );
        assert!(!missing.exists());
        assert_eq!(reporter.list_pending(), captured);

        let refused = call_served(&handler, tool, dir.path(), json!({})).await;
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(refused["error"]["kind"], "invalid_argument");
        assert_eq!(refused["error"]["field"], "board");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("must name a regular file")
        );
        assert_eq!(reporter.list_pending(), captured);

        std::fs::write(&replacement, LIVE).unwrap();
        let conflict = call_served(&handler, tool, &board, json!({})).await;
        assert_eq!(conflict["isError"], true, "{conflict}");
        assert_eq!(conflict["error"]["kind"], "conflict");
        assert!(
            conflict["message"]
                .as_str()
                .unwrap()
                .contains("saved PCB changed during CLI DRC")
        );
        assert_eq!(reporter.list_pending(), captured);

        for (file, sync, kind, diagnostic) in [
            (
                "report.kicad_pcb",
                false,
                "unsafe_file_fallback",
                "KiCad editor lock",
            ),
            (
                "sync-report.kicad_pcb",
                true,
                "unsafe_file_fallback",
                "KiCad editor lock",
            ),
        ] {
            let output = dir.path().join(file);
            std::fs::copy(&board, &output).unwrap();
            copperpour_sexp::writer::test_hooks::lock_before_replace(&output, "{}");
            commands.lock().unwrap().clear();
            let refused = call_served(
                &handler,
                tool,
                &board,
                json!({"output":output,"sync_live_board":sync}),
            )
            .await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert_eq!(refused["error"]["kind"], kind, "{refused}");
            assert!(refused["message"].as_str().unwrap().contains(diagnostic));
            assert_eq!(refused["report_publication"], "refused");
            assert_eq!(refused["source_evidence"]["live_board_synced"], sync);
            assert_eq!(refused["outcome"]["retry"]["safe"], !sync);
            assert_eq!(
                commands
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|s| s.ends_with("SaveDocument"))
                    .count(),
                usize::from(sync)
            );
            assert_eq!(std::fs::read_to_string(&output).unwrap(), LIVE);
            assert_eq!(reporter.list_pending(), captured);
        }

        let output = dir.path().join("unverified.json");
        copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&output);
        let unverified = call_served(
            &handler,
            tool,
            &board,
            json!({"output":output,"sync_live_board":true}),
        )
        .await;
        assert_eq!(unverified["isError"], true, "{unverified}");
        assert_eq!(unverified["error"]["kind"], "mutation_outcome_uncertain");
        assert_eq!(unverified["error"]["operation"], "publish_drc_report");
        assert_eq!(unverified["report_publication"], "unverified");
        assert_eq!(unverified["outcome"]["retry"]["scope"], "inspect_target");
        assert_eq!(unverified["source_evidence"]["live_board_synced"], true);
        assert!(output.is_file());
        let after_publication = reporter.list_pending();
        assert_eq!(after_publication.len(), 2);
        assert!(after_publication.contains(&captured[0]));
        assert!(after_publication.iter().any(|entry| entry != &captured[0]
            && entry.count == 1
            && entry.payload.tool.as_deref() == Some(tool)
            && entry.payload.error_kind.as_deref() == Some("mutation_outcome_uncertain")));

        std::fs::write(
            dir.path().join("fixture-report.json"),
            r#"{"violations":[null]}"#,
        )
        .unwrap();
        let unexpected = call_served(&handler, tool, &board, json!({})).await;
        assert_eq!(unexpected["isError"], true, "{unexpected}");
        assert_eq!(unexpected["error"]["kind"], "handler_error");
        assert!(
            unexpected["message"]
                .as_str()
                .unwrap()
                .contains("no valid 'violations' array")
        );
        let pending = reporter.list_pending();
        assert_eq!(pending.len(), 3);
        assert!(
            after_publication
                .iter()
                .all(|report| pending.contains(report))
        );
        assert!(pending.iter().any(|entry| entry.count == 1
            && entry.payload.tool.as_deref() == Some(tool)
            && entry.payload.error_kind.as_deref() == Some("handler_error")));
    }
}

#[tokio::test]
async fn served_report_failure_preserves_completed_sync_receipt_and_preflights_obvious_errors() {
    for tool in ["run_drc", "get_drc_violations"] {
        for preexisting in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let output = board.with_extension("report");
            std::fs::write(
                dir.path().join("fixture-report.json"),
                r#"{"violations":[],"unconnected_items":[],"schematic_parity":[],"ignored_checks":[null]}"#,
            )
            .unwrap();
            std::fs::write(
                dir.path().join("fixture-stderr.txt"),
                // KiCad 10.0.8's German message (#1355).
                "Konnte Schaltplannetzliste für Paritätstests nicht abrufen.\n",
            )
            .unwrap();
            if preexisting {
                std::fs::create_dir(&output).unwrap();
            }
            let commands = Arc::new(Mutex::new(Vec::new()));
            let server = mock(&board, commands.clone(), "report-fail");
            let handler = handler(server.address(), &executable).await;
            #[cfg(feature = "issue-reporting")]
            let reporter = isolated_reporter(&handler, dir.path());
            let result = call_served(
                &handler,
                tool,
                &board,
                json!({"sync_live_board":true,"output":output.display().to_string()}),
            )
            .await;
            assert_eq!(result["isError"], true, "{result}");
            #[cfg(feature = "issue-reporting")]
            assert!(reporter.list_pending().is_empty());
            if preexisting {
                assert_eq!(result["error"]["kind"], "invalid_argument");
                assert_eq!(result["outcome"]["status"], "failed", "{result}");
                assert!(commands.lock().unwrap().is_empty());
                assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
            } else {
                assert_eq!(result["error"]["kind"], "conflict");
                assert!(
                    result["message"]
                        .as_str()
                        .unwrap()
                        .contains("No report was published")
                );
                assert!(output.is_dir());
                assert_eq!(result["source_evidence"]["live_board_synced"], true);
                assert_eq!(result["source_evidence"]["source"], "saved_file");
                assert_eq!(result["outcome"]["status"], "partial", "{result}");
                assert_eq!(
                    result["categories_not_reported"],
                    json!(["schematic_parity"])
                );
                assert!(result["ignored_checks_diagnostic"].is_string(), "{result}");
                assert!(
                    result["schematic_parity_diagnostic"].is_string(),
                    "{result}"
                );
                assert_eq!(result["outcome"]["retry"]["safe"], false, "{result}");
                assert_eq!(
                    result["outcome"]["retry"]["scope"], "inspect_target",
                    "{result}"
                );
                assert_snapshot_hash_matches_cli_input(&result, &board);
                assert_eq!(std::fs::read_to_string(&board).unwrap(), LIVE);
                assert_eq!(
                    commands
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|s| s.ends_with("SaveDocument"))
                        .count(),
                    1
                );
            }
        }
    }
}

#[tokio::test]
async fn report_output_cannot_replace_drc_inputs() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "ok");
        let missing_parent = dir.path().join("not-created");
        let traversal_alias = missing_parent.join("..").join(board.file_name().unwrap());
        let existing_parent = dir.path().join("existing");
        std::fs::create_dir(&existing_parent).unwrap();
        let absent_rules = board.with_extension("kicad_dru");
        let absent_alias = existing_parent
            .join("..")
            .join(absent_rules.file_name().unwrap());
        for output in [absent_alias, absent_rules.join("nested/report.json")] {
            let refused = call(
                tool,
                &board,
                server.address(),
                &executable,
                json!({"output":output}),
            )
            .await;
            assert_eq!(refused["isError"], true, "{refused}");
            assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused}");
            assert!(!absent_rules.exists());
        }
        let direct_inputs =
            ["kicad_pro", "kicad_dru", "kicad_sch"].map(|ext| board.with_extension(ext));
        for input in &direct_inputs {
            std::fs::write(input, b"source sentinel").unwrap();
        }
        for output in [&board, &traversal_alias]
            .into_iter()
            .chain(direct_inputs.iter())
        {
            let result = call(
                tool,
                &board,
                server.address(),
                &executable,
                json!({"sync_live_board":true,"output":output}),
            )
            .await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "invalid_argument", "{result}");
            assert!(commands.lock().unwrap().is_empty());
            assert!(!board.with_extension("kicad_pcb.observed").exists());
            assert!(!missing_parent.exists());
            assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        }
        for input in &direct_inputs {
            assert_eq!(std::fs::read(input).unwrap(), b"source sentinel");
        }
    }
}

#[tokio::test]
async fn report_output_cannot_replace_a_saved_schematic_sheet() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project_ownership");
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("complex_hierarchy.kicad_pcb");
        let root = board.with_extension("kicad_sch");
        let child = dir.path().join("ampli_ht.kicad_sch");
        let renamed = dir.path().join("sheet-without-schematic-extension");
        std::fs::write(&board, OLD).unwrap();
        std::fs::copy(fixtures.join(root.file_name().unwrap()), &root).unwrap();
        std::fs::copy(fixtures.join(child.file_name().unwrap()), &child).unwrap();
        let original = std::fs::read_to_string(&child).unwrap();
        assert!(original.starts_with("(kicad_sch"));
        let unusual_header = original.replacen("(kicad_sch", "(\n# sheet header\n kicad_sch", 1);
        std::fs::write(&renamed, &unusual_header).unwrap();
        assert!(
            std::fs::read_to_string(&root)
                .unwrap()
                .contains("ampli_ht.kicad_sch")
        );
        let executable = cli_fixture(dir.path(), &board);
        for (output, contents) in [
            (&child, original.as_bytes()),
            (&renamed, unusual_header.as_bytes()),
        ] {
            if output == &renamed {
                let root_text = std::fs::read_to_string(&root).unwrap();
                std::fs::write(
                    &root,
                    root_text.replace(
                        "ampli_ht.kicad_sch",
                        renamed.file_name().unwrap().to_str().unwrap(),
                    ),
                )
                .unwrap();
            }
            let result = call(tool, &board, "", &executable, json!({"output":output})).await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "invalid_argument");
            assert_eq!(result["error"]["field"], "output");
            assert_eq!(std::fs::read(output).unwrap(), contents);
            assert!(!board.with_extension("kicad_pcb.observed").exists());
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn report_output_does_not_populate_a_dangling_drc_input() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        let rules = board.with_extension("kicad_dru");
        let output = dir.path().join("settings.json");
        std::fs::write(&board, OLD).unwrap();
        std::os::unix::fs::symlink(&output, &rules).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let result = call(tool, &board, "", &executable, json!({"output":output})).await;
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "invalid_argument");
        assert_eq!(result["error"]["field"], "output");
        assert!(!output.exists());
        assert!(!board.with_extension("kicad_pcb.observed").exists());
        assert_eq!(std::fs::read_link(&rules).unwrap(), output);
    }
}

/// A kicad-cli that prints `diagnostic`, writes nothing and exits with `code`.
#[cfg(feature = "issue-reporting")]
fn cli_that_fails(dir: &Path, code: i32, diagnostic: &str) -> std::path::PathBuf {
    cli::test_support::write_script(
        dir,
        &format!("failing-drc-{code}"),
        &format!("#!/bin/sh\nprintf '%s\\n' '{diagnostic}' >&2\nexit {code}\n"),
        &format!("@echo off\r\necho {diagnostic} 1>&2\r\nexit /b {code}\r\n"),
    )
}

/// A name no file can have, on this system.
#[cfg(feature = "issue-reporting")]
fn impossible_name(extension: &str) -> String {
    if cfg!(windows) {
        format!("a?b.{extension}")
    } else {
        format!("{}.{extension}", "a".repeat(300))
    }
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn saved_drc_blames_the_board_it_cannot_open() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("clock.kicad_pcb");
        std::fs::write(&file, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &file);
        let handler = handler("", &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());
        let output = dir.path().join("report.json");
        for (board, kind, diagnostic) in [
            (
                dir.path().join("no.kicad_pcb"),
                "file_not_found",
                "Board not found",
            ),
            (
                file.join("no.kicad_pcb"),
                "file_not_found",
                "Board not found",
            ),
            (
                dir.path().to_path_buf(),
                "invalid_argument",
                "must name a regular file",
            ),
            (
                "bad\0name.kicad_pcb".into(),
                "invalid_argument",
                "cannot open",
            ),
            (
                dir.path().join(impossible_name("kicad_pcb")),
                "invalid_argument",
                "Choose a shorter, valid filename",
            ),
        ] {
            // The report path is checked against the board's files first.
            for extra in [json!({}), json!({ "output": output })] {
                let result = call_served(&handler, tool, &board, extra).await;
                assert_eq!(result["isError"], true, "{result}");
                assert_eq!(result["error"]["kind"], kind, "{result}");
                if kind == "invalid_argument" {
                    assert_eq!(result["error"]["field"], "board", "{result}");
                }
                let message = result["message"].as_str().unwrap();
                assert!(message.contains(diagnostic), "{message}");
                assert_eq!(result["outcome"]["status"], "failed", "{result}");
            }
        }
        assert!(reporter.list_pending().is_empty());
        assert!(!output.exists());
        assert!(!file.with_extension("kicad_pcb.observed").exists());
    }
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn saved_drc_types_a_missing_cli_and_an_unloadable_board_and_reports_the_rest() {
    for tool in ["run_drc", "get_drc_violations", "list_drc_exclusions"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        std::fs::write(
            board.with_extension("kicad_pro"),
            r#"{"board":{"design_settings":{"drc_exclusions":[]}}}"#,
        )
        .unwrap();

        let absent = dir.path().join("no-such-kicad-cli");
        let load = "Failed to load board: Expecting";
        for (executable, kind, diagnostic) in [
            (absent, "plan_blocked", "Install KiCad 10"),
            (cli_that_fails(dir.path(), 3, load), "malformed_file", load),
        ] {
            let handler = handler("", &executable).await;
            let reporter = isolated_reporter(&handler, dir.path());
            let result = call_served(&handler, tool, &board, json!({})).await;
            assert_eq!(result["isError"], true, "{tool}: {result}");
            assert_eq!(result["error"]["kind"], kind, "{tool}: {result}");
            let message = result["message"].as_str().unwrap();
            assert!(message.contains(diagnostic), "{message}");
            if kind == "malformed_file" {
                assert_eq!(
                    result["error"]["path"],
                    copperpour_sexp::paths::display_path(&board)
                );
            }
            assert!(reporter.list_pending().is_empty(), "{tool}: {result}");
        }

        // 4 is about the temporary report, not the caller's `output`.
        for code in [1, 2, 4] {
            let executable = cli_that_fails(dir.path(), code, "Something else");
            let handler = handler("", &executable).await;
            let store = tempfile::tempdir().unwrap();
            let reporter = isolated_reporter(&handler, store.path());
            let result = call_served(&handler, tool, &board, json!({})).await;
            assert_eq!(result["error"]["kind"], "handler_error", "{result}");
            let message = result["message"].as_str().unwrap();
            assert!(message.contains("Something else"), "{message}");
            let pending = reporter.list_pending();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].payload.tool.as_deref(), Some(tool));
        }
    }
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn a_report_name_the_system_refuses_is_an_output_refusal_before_cli() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let handler = handler("", &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());
        let output = dir.path().join(impossible_name("json"));
        let result = call_served(&handler, tool, &board, json!({ "output": output })).await;
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "invalid_argument", "{result}");
        assert_eq!(result["error"]["field"], "output");
        let message = result["message"].as_str().unwrap();
        for part in [
            "cannot write",
            "Choose a shorter, valid filename",
            "No refill, save or CLI DRC was started",
        ] {
            assert!(message.contains(part), "{message}");
        }
        assert_eq!(result["outcome"]["status"], "failed", "{result}");
        assert!(reporter.list_pending().is_empty());
        assert!(!board.with_extension("kicad_pcb.observed").exists());
    }
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn saved_drc_refuses_missing_temporary_report_across_all_drc_tools() {
    for tool in ["run_drc", "get_drc_violations", "list_drc_exclusions"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        std::fs::write(
            board.with_extension("kicad_pro"),
            r#"{"board":{"design_settings":{"drc_exclusions":[]}}}"#,
        )
        .unwrap();
        let executable = cli::test_support::write_script(
            dir.path(),
            "drc-no-report",
            "#!/bin/sh\nprintf 'Found 0 violations\\nSaved DRC Report\\n'\nexit 0\n",
            "@echo off\r\necho Found 0 violations\r\necho Saved DRC Report\r\nexit /b 0\r\n",
        );
        let handler = handler("", &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());
        let result = call_served(&handler, tool, &board, json!({})).await;
        assert_eq!(result["isError"], true, "{tool}: {result}");
        assert_eq!(result["error"]["kind"], "plan_blocked", "{tool}: {result}");
        assert_eq!(
            result["error"]["operation"], "saved_file_drc",
            "{tool}: {result}"
        );
        let message = result["message"].as_str().unwrap();
        for expected in [
            "without creating the temporary DRC report",
            "Found 0 violations",
            if cfg!(windows) { "TMP/TEMP" } else { "TMPDIR" },
        ] {
            assert!(message.contains(expected), "{tool}: {message}");
        }
        assert!(reporter.list_pending().is_empty(), "{tool}: {result}");
    }

    // With live synchronization, a missing report after save stays uncertain.
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("clock.kicad_pcb");
    std::fs::write(&board, OLD).unwrap();
    let executable = cli::test_support::write_script(
        dir.path(),
        "drc-no-report-live",
        "#!/bin/sh\nprintf 'Saved DRC Report\\n'\nexit 0\n",
        "@echo off\r\necho Saved DRC Report\r\nexit /b 0\r\n",
    );
    let commands = Arc::new(Mutex::new(Vec::new()));
    let server = mock(&board, commands, "ok");
    let result = call(
        "run_drc",
        &board,
        server.address(),
        &executable,
        json!({"sync_live_board": true, "refill_zones": false}),
    )
    .await;
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(
        result["error"]["kind"], "mutation_outcome_uncertain",
        "{result}"
    );
    assert_eq!(result["outcome"]["status"], "uncertain", "{result}");
}

/// The served result when DRC ran and only its report could not be written.
#[cfg(feature = "issue-reporting")]
async fn assert_unwritable_report(tool: &str, dir: &Path, output: &Path, advice: &str) {
    let board = dir.join("clock.kicad_pcb");
    for sync in [false, true] {
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir, &board);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "ok");
        let handler = handler(server.address(), &executable).await;
        let reporter = isolated_reporter(&handler, dir);
        let result = call_served(
            &handler,
            tool,
            &board,
            json!({"output": output, "sync_live_board": sync}),
        )
        .await;
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "invalid_argument", "{result}");
        assert_eq!(result["error"]["field"], "output");
        let message = result["message"].as_str().unwrap();
        assert!(message.contains(advice), "{message}");
        assert!(message.contains("CLI DRC completed"), "{message}");
        assert_eq!(message.contains("Board synchronization"), sync, "{message}");
        assert_eq!(result["report_publication"], "refused", "{result}");
        assert_eq!(result["outcome"]["status"], "partial", "{result}");
        assert_eq!(result["outcome"]["retry"]["safe"], !sync, "{result}");
        assert_eq!(result["source_evidence"]["live_board_synced"], sync);
        assert_snapshot_hash_matches_cli_input(&result, &board);
        assert!(reporter.list_pending().is_empty());
    }
}

#[cfg(all(windows, feature = "issue-reporting"))]
#[tokio::test]
async fn a_report_another_program_holds_is_an_output_refusal() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;

    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("report.json");
        std::fs::write(&output, "old report").unwrap();
        let hold = |share| {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(share)
                .open(&output)
                .unwrap()
        };

        let held = hold(FILE_SHARE_READ);
        assert_unwritable_report(tool, dir.path(), &output, "that has the file open").await;
        drop(held);

        // Not even readable: refused before DRC starts.
        let held = hold(0);
        let board = dir.path().join("clock.kicad_pcb");
        let _ = std::fs::remove_file(board.with_extension("kicad_pcb.observed"));
        let executable = cli_fixture(dir.path(), &board);
        let result = call(tool, &board, "", &executable, json!({ "output": output })).await;
        assert_eq!(result["error"]["kind"], "invalid_argument", "{result}");
        assert_eq!(result["error"]["field"], "output");
        let message = result["message"].as_str().unwrap();
        assert!(message.contains("Close the program"), "{message}");
        assert!(!board.with_extension("kicad_pcb.observed").exists());
        drop(held);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "old report");
    }
}

#[cfg(all(unix, feature = "issue-reporting"))]
#[tokio::test]
async fn permissions_on_the_board_and_the_report_path_are_refusals() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };

    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        mode(&board, 0o000);
        // Privileged runners bypass mode bits. Credit only an actual OS refusal.
        if std::fs::read(&board).is_ok() {
            eprintln!("permission witness unavailable: mode bits did not prevent reading");
            return;
        }
        let executable = cli_fixture(dir.path(), &board);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let server = mock(&board, commands.clone(), "ok");
        let handler = handler(server.address(), &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());
        let result = call_served(&handler, tool, &board, json!({})).await;
        mode(&board, 0o644);
        assert_eq!(result["error"]["kind"], "plan_blocked", "{result}");
        let message = result["message"].as_str().unwrap();
        assert!(message.contains("Grant read access"), "{message}");

        let parent = dir.path().join("unsearchable");
        std::fs::create_dir(&parent).unwrap();
        let output = parent.join("report.json");
        // A folder that cannot be searched, and one that takes no file.
        for denied in [0o000, 0o555] {
            mode(&parent, denied);
            commands.lock().unwrap().clear();
            let args = json!({ "output": output, "sync_live_board": true });
            let result = call_served(&handler, tool, &board, args).await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "invalid_argument", "{result}");
            assert_eq!(result["error"]["field"], "output");
            let message = result["message"].as_str().unwrap();
            for part in [
                "writable directory",
                "No refill, save or CLI DRC was started",
            ] {
                assert!(message.contains(part), "{message}");
            }
            assert_eq!(result["outcome"]["status"], "failed", "{result}");
            assert!(commands.lock().unwrap().is_empty(), "KiCad was asked");
            assert!(reporter.list_pending().is_empty());
            assert!(!board.with_extension("kicad_pcb.observed").exists());
        }
        mode(&parent, 0o755);
        assert!(!output.exists());

        // The folder takes a file, but the writer's longer scratch name fails.
        let long = dir.path().join("x".repeat(250));
        assert_unwritable_report(tool, dir.path(), &long, "Choose a shorter").await;
    }
}

/// An error that does not say `output` is at fault: a link loop, and one of
/// the board's own files that cannot be resolved.
#[cfg(all(unix, feature = "issue-reporting"))]
#[tokio::test]
async fn report_path_inspection_error_remains_reportable() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    for tool in ["run_drc", "get_drc_violations"] {
        for input_fault in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("clock.kicad_pcb");
            std::fs::write(&board, OLD).unwrap();
            let executable = cli_fixture(dir.path(), &board);
            let parent = dir.path().join("unsearchable");
            std::fs::create_dir(&parent).unwrap();
            let (output, expected) = if input_fault {
                symlink(parent.join("rules"), board.with_extension("kicad_dru")).unwrap();
                std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
                if std::fs::read_dir(&parent).is_ok() {
                    eprintln!("input witness unavailable: mode bits did not prevent reading");
                    continue;
                }
                (
                    dir.path().join("report.json"),
                    "could not resolve DRC input",
                )
            } else {
                let output = dir.path().join("loop.json");
                symlink(&output, &output).unwrap();
                (output, "could not resolve DRC report destination")
            };
            let handler = handler("", &executable).await;
            let reporter = isolated_reporter(&handler, dir.path());
            let result = call_served(&handler, tool, &board, json!({ "output": output })).await;
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["error"]["kind"], "handler_error", "{result}");
            let message = result["message"].as_str().unwrap();
            assert!(message.contains(expected), "{message}");
            let pending = reporter.list_pending();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].count, 1);
            assert_eq!(pending[0].payload.tool.as_deref(), Some(tool));
            assert_eq!(
                pending[0].payload.error_kind.as_deref(),
                Some("handler_error")
            );
            assert!(!board.with_extension("kicad_pcb.observed").exists());
        }
    }
}

#[cfg(all(unix, feature = "issue-reporting"))]
#[tokio::test]
async fn saved_drc_reread_io_failure_remains_reportable() {
    use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        let output = dir.path().join("report.json");
        std::fs::write(&board, OLD).unwrap();
        let original = std::fs::metadata(&board).unwrap().permissions();
        std::fs::set_permissions(&board, std::fs::Permissions::from_mode(0o000)).unwrap();
        let permission_error = std::fs::read(&board).err();
        std::fs::set_permissions(&board, original.clone()).unwrap();
        let Some(error) =
            permission_error.filter(|error| error.kind() == ErrorKind::PermissionDenied)
        else {
            eprintln!(
                "DRC source re-read I/O witness unavailable: mode bits did not prevent reading"
            );
            return;
        };
        let executable = cli::test_support::write_script(
            dir.path(),
            "revoke-board-read",
            "#!/bin/sh\nset -eu\nprev=\nfor a; do [ \"$prev\" != --output ] || out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
             printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\n\
             chmod 000 \"$last\"\n",
            "",
        );
        let handler = handler("", &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());
        let result = call_served(&handler, tool, &board, json!({ "output": output })).await;
        let observed = std::fs::metadata(&board).unwrap().permissions().mode();
        std::fs::set_permissions(&board, original).unwrap();
        assert_eq!(
            observed & 0o777,
            0,
            "CLI did not exercise the re-read failure"
        );
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "handler_error");
        let message = result["message"].as_str().unwrap();
        assert!(message.contains("could not re-read DRC board"), "{message}");
        assert!(message.contains(&error.to_string()), "{message}");
        let pending = reporter.list_pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].count, 1);
        assert_eq!(pending[0].payload.tool.as_deref(), Some(tool));
        assert_eq!(
            pending[0].payload.error_kind.as_deref(),
            Some("handler_error")
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        assert!(!output.exists());
    }
}

#[cfg(all(unix, feature = "issue-reporting"))]
#[tokio::test]
async fn saved_drc_reread_after_parent_replacement_is_a_conflict() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("project");
        let board = parent.join("clock.kicad_pcb");
        let output = dir.path().join("report.json");
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(&board, OLD).unwrap();
        let executable = cli::test_support::write_script(
            dir.path(),
            "replace-board-parent",
            "#!/bin/sh\nset -eu\nprev=\nfor a; do [ \"$prev\" != --output ] || out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
             printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\n\
             parent=$(dirname \"$last\")\n\
             mv \"$parent\" \"$parent.moved\"\n\
             printf '%s' 'replacement' > \"$parent\"\n",
            "",
        );
        let handler = handler("", &executable).await;
        let reporter = isolated_reporter(&handler, dir.path());
        let result = call_served(&handler, tool, &board, json!({ "output": output })).await;
        assert_eq!(std::fs::read_to_string(&parent).unwrap(), "replacement");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("project.moved/clock.kicad_pcb")).unwrap(),
            OLD
        );
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "conflict");
        assert!(reporter.list_pending().is_empty());
        assert!(!output.exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn redirected_report_parent_cannot_replace_a_drc_input() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        let rules = board.with_extension("kicad_dru");
        std::fs::write(&board, OLD).unwrap();
        std::fs::write(&rules, b"source rules").unwrap();
        let parent = dir.path().join("reports");
        std::fs::create_dir(&parent).unwrap();
        let output = parent.join(rules.file_name().unwrap());
        let executable = cli::test_support::write_script(
            dir.path(),
            "redirect-report",
            "#!/bin/sh\nset -eu\nprev=\nfor a; do [ \"$prev\" != --output ] || out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
             dir=$(dirname \"$last\")\n\
             rmdir \"$dir/reports\"\n\
             ln -s \"$dir\" \"$dir/reports\"\n\
             printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\n",
            "",
        );
        let handler = handler("", &executable).await;
        #[cfg(feature = "issue-reporting")]
        let reporter = isolated_reporter(&handler, dir.path());
        let result = call_served(&handler, tool, &board, json!({"output":output})).await;
        assert!(std::fs::symlink_metadata(&parent).unwrap().is_symlink());
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "conflict");
        assert!(
            result["message"]
                .as_str()
                .unwrap()
                .contains("No report was published")
        );
        assert_eq!(result["report_publication"], "refused");
        assert_eq!(result["outcome"]["status"], "partial");
        assert_eq!(
            result["source_evidence"]["board_sha256"],
            sha256_hex(OLD.as_bytes())
        );
        assert_eq!(std::fs::read(&rules).unwrap(), b"source rules");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        #[cfg(feature = "issue-reporting")]
        assert!(reporter.list_pending().is_empty());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn report_destination_is_rechecked_after_staging() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        let rules = board.with_extension("kicad_dru");
        let output = dir.path().join("report.json");
        std::fs::write(&board, OLD).unwrap();
        std::fs::write(&rules, b"source rules").unwrap();
        std::fs::write(&output, b"old report").unwrap();
        let executable = cli_fixture(dir.path(), &board);
        copperpour_sexp::writer::test_hooks::link_before_final_check(&output, &rules);
        let result = call(tool, &board, "", &executable, json!({"output":output})).await;
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["error"]["kind"], "conflict");
        assert_eq!(result["report_publication"], "refused");
        assert_eq!(result["outcome"]["status"], "partial");
        assert_eq!(std::fs::read_link(&output).unwrap(), rules);
        assert_eq!(std::fs::read(&rules).unwrap(), b"source rules");
    }
}

#[tokio::test]
async fn saved_drc_distinguishes_unverified_publication_from_a_refusal() {
    use copperpour_sexp::writer::test_hooks;
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let output = dir.path().join("report.json");
        test_hooks::fail_directory_sync_after_replace(&output);
        let after_rename = call(tool, &board, "", &executable, json!({"output":output})).await;
        assert_eq!(after_rename["isError"], true, "{after_rename}");
        assert_eq!(
            after_rename["error"]["kind"], "mutation_outcome_uncertain",
            "{after_rename}"
        );
        assert_eq!(
            after_rename["outcome"]["status"], "partial",
            "{after_rename}"
        );
        assert_eq!(
            after_rename["outcome"]["retry"]["safe"], false,
            "{after_rename}"
        );
        assert_eq!(
            after_rename["report_publication"], "unverified",
            "{after_rename}"
        );
        let report: Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
        assert_eq!(report["source_evidence"], after_rename["source_evidence"]);

        test_hooks::save_after_replace(&output, "external replacement");
        let readback = call(tool, &board, "", &executable, json!({"output":output})).await;
        assert_eq!(readback["isError"], true, "{readback}");
        assert_eq!(readback["error"]["kind"], "mutation_outcome_uncertain");
        assert_eq!(readback["error"]["path"], output.display().to_string());
        assert_eq!(readback["report_publication"], "unverified");
        assert_eq!(readback["outcome"]["retry"]["scope"], "inspect_target");
        assert_eq!(
            std::fs::read_to_string(&output).unwrap(),
            "external replacement"
        );

        let output = dir.path().join("report.KICAD_PCB");
        std::fs::copy(&board, &output).unwrap();
        test_hooks::lock_before_replace(&output, "{}");
        let refused = call(tool, &board, "", &executable, json!({"output":output})).await;
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(
            refused["error"]["kind"], "unsafe_file_fallback",
            "{refused}"
        );
        assert_eq!(refused["outcome"]["status"], "partial", "{refused}");
        assert_eq!(refused["report_publication"], "refused", "{refused}");
        assert_eq!(refused["outcome"]["retry"]["safe"], true, "{refused}");
        assert_snapshot_hash_matches_cli_input(&refused, &board);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), OLD);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
    }
}

#[tokio::test]
async fn ownership_enrichment_failure_is_not_counted_as_an_unchecked_category() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, [0xff]).unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
            board.with_extension("kicad_sch"),
        )
        .unwrap();
        let executable = cli_fixture(dir.path(), &board);
        std::fs::write(
            dir.path().join("fixture-report.json"),
            include_str!("../../tests/fixtures/drc_ownership_j1.drc.json"),
        )
        .unwrap();
        let body = call(tool, &board, "", &executable, json!({})).await;
        assert_eq!(body["isError"], false, "{body}");
        assert!(body["ownership_diagnostic"].is_string(), "{body}");
        assert_eq!(
            body["violations"][0]["items"][0]["ownership_status"], "unavailable",
            "{body}"
        );
        assert_eq!(body["categories_not_reported"], json!([]), "{body}");
        assert_eq!(body["outcome"]["status"], "partial", "{body}");
        assert_eq!(body["outcome"]["completed"], 3, "{body}");
        assert_eq!(body["outcome"]["failed"], 0, "{body}");
    }
}

#[tokio::test]
async fn malformed_drc_rows_cannot_claim_checked_coverage() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let report_path = dir.path().join("fixture-report.json");
        for (category, invalid) in [
            ("schematic_parity", Value::Null),
            (
                "unconnected_items",
                json!({"severity":"error","type":"unconnected","items":{}}),
            ),
            ("violations", Value::Null),
            (
                "violations",
                json!({"severity":"error","type":"clearance","items":[null]}),
            ),
            (
                "violations",
                json!({"severity":"wraning","type":"clearance","items":[]}),
            ),
        ] {
            let mut report = json!({"violations":[],"unconnected_items":[],"schematic_parity":[]});
            report[category] =
                json!([{"severity":"error","type":"same_category","items":[]}, invalid]);
            std::fs::write(&report_path, report.to_string()).unwrap();
            let body = call(tool, &board, "", &executable, json!({})).await;
            assert_eq!(body["isError"], true, "{body}");
            assert_eq!(body["error"]["kind"], "handler_error");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("no valid '{category}' array"))
            );
            assert_eq!(body["outcome"]["status"], "failed");
            assert!(body.get("violations").is_none());
        }
    }
}

#[tokio::test]
async fn malformed_ignored_checks_are_not_an_empty_list_or_complete_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("clock.kicad_pcb");
    std::fs::write(&board, OLD).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
        board.with_extension("kicad_sch"),
    )
    .unwrap();
    let executable = cli_fixture(dir.path(), &board);
    let raw = json!({
        "violations":[{"severity":"info","type":"clearance","items":[{"description":"item without UUID"}]}],
        "unconnected_items":[],
        "schematic_parity":[],
        "ignored_checks":[{"key":"silk_overlap"},null],
    });
    std::fs::write(dir.path().join("fixture-report.json"), raw.to_string()).unwrap();
    for tool in ["run_drc", "get_drc_violations"] {
        let body = call(tool, &board, "", &executable, json!({"severity":"info"})).await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(body["ignored_checks"], Value::Null);
        assert!(body["ignored_checks_diagnostic"].is_string());
        assert_eq!(body["outcome"]["status"], "partial");
        assert_eq!(body["outcome"]["completed"], 3);
        assert_eq!(
            body["violations"][0]["items"][0]["description"],
            "item without UUID"
        );
    }
    for (tool, drc) in readiness_drc_summaries(&board, &executable).await {
        assert_eq!(
            drc.get("ignored_checks"),
            Some(&Value::Null),
            "{tool}: {drc}"
        );
        assert!(
            drc["ignored_checks_diagnostic"].is_string(),
            "{tool}: {drc}"
        );
    }
}

#[tokio::test]
async fn report_publication_does_not_truncate_a_hard_linked_board() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let executable = cli_fixture(dir.path(), &board);
        let output = dir.path().join("report.json");
        std::fs::hard_link(&board, &output).unwrap();
        let result = call(
            tool,
            &board,
            "",
            &executable,
            json!({"output":output.display().to_string()}),
        )
        .await;
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OLD);
        let report: Value =
            serde_json::from_str(&std::fs::read_to_string(&output).unwrap()).unwrap();
        assert!(report["violations"].as_array().unwrap().is_empty());
    }
}

/// Requires a disposable, already-open KiCad 10 board, never a working design.
#[tokio::test]
#[ignore = "requires disposable live KiCad board and KICAD_API_SOCKET"]
async fn live_drc_drops_deleted_via_uuid_after_refill_and_save() {
    let board = std::path::PathBuf::from(
        crate::app_dirs::env_var("LIVE_KICAD_BOARD").expect("disposable board path"),
    );
    let address = std::env::var("KICAD_API_SOCKET").expect("live IPC endpoint");
    let executable = std::path::PathBuf::from(
        crate::app_dirs::env_var("TEST_KICAD_CLI").expect("CLI executable"),
    );
    let run_drc_via = check_live_drc("run_drc", &board, &address, &executable).await;
    let export_via = check_live_drc("get_drc_violations", &board, &address, &executable).await;
    assert_ne!(
        run_drc_via, export_via,
        "distinct newly created stale via trials"
    );
}

async fn check_live_drc(tool: &str, board: &Path, address: &str, executable: &Path) -> String {
    let client = copperpour_ipc::KiCadIpcClient::new(address);
    client.find_open_board(board).unwrap();
    let net = client
        .get_nets()
        .unwrap()
        .into_iter()
        .find(|net| !net.name.is_empty())
        .expect("named net");
    client.add_via(&net.name, 100.0, 120.0, 0.4, 0.8).unwrap();
    client.save_board().unwrap();
    let saved = std::fs::read_to_string(board).unwrap();
    let tree = copperpour_sexp::parse_sexp(&saved).unwrap();
    let via = tree
        .find_all("via")
        .into_iter()
        .find(|node| {
            node.find("at")
                .is_some_and(|at| at.get_f64(1) == Some(100.0) && at.get_f64(2) == Some(120.0))
        })
        .expect("created via");
    let uuid = via
        .find("uuid")
        .unwrap()
        .get(1)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    client.delete_items(vec![uuid.clone()]).unwrap();
    // Add an unfilled native copper zone as a second observable outcome:
    // a refill acknowledgement alone must not pass the live regression.
    let corners: Vec<_> = tree
        .find_all("gr_line")
        .into_iter()
        .filter(|node| {
            node.find("layer")
                .and_then(|layer| layer.get(1))
                .and_then(copperpour_sexp::SexpNode::as_str)
                == Some("Edge.Cuts")
        })
        .flat_map(|node| [node.find("start"), node.find("end")])
        .flatten()
        .map(|point| (point.get_f64(1).unwrap(), point.get_f64(2).unwrap()))
        .collect();
    assert!(
        !corners.is_empty(),
        "native fixture must have a line-based board outline"
    );
    let left = corners.iter().map(|p| p.0).fold(f64::INFINITY, f64::min) + 0.5;
    let right = corners
        .iter()
        .map(|p| p.0)
        .fold(f64::NEG_INFINITY, f64::max)
        - 0.5;
    let top = corners.iter().map(|p| p.1).fold(f64::INFINITY, f64::min) + 0.5;
    let bottom = corners
        .iter()
        .map(|p| p.1)
        .fold(f64::NEG_INFINITY, f64::max)
        - 0.5;
    let points = [(left, top), (right, top), (right, bottom), (left, bottom)];
    let zone = copperpour_ipc::builders::build_zone(
        &copperpour_ipc::builders::ZoneSpec {
            layer: "F.Cu",
            net_name: &net.name,
            points: &points,
            clearance_mm: 0.3,
            min_thickness_mm: 0.25,
            name: "issue408-live-refill",
            priority: 1,
            connection: kiapi::board::types::ZoneConnectionStyle::ZcsFull,
            thermal_gap_mm: copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM,
            thermal_spoke_width_mm: copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM,
            island_mode: kiapi::board::types::IslandRemovalMode::IrmAlways,
            min_island_area_mm2: 0.0,
        },
        net.netcode,
    );
    assert!(!zone.filled && zone.filled_polygons.is_empty());
    let created = client
        .create_items_returning(vec![copperpour_ipc::builders::pack_any(
            &zone,
            "kiapi.board.types.Zone",
        )])
        .unwrap();
    let zone_id = created
        .iter()
        .map(|item| kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap())
        .next()
        .unwrap()
        .id
        .unwrap()
        .value;
    assert!(
        std::fs::read_to_string(board).unwrap().contains(&uuid),
        "deletion must still be unsaved for this regression"
    );
    let stale = call(
        tool,
        board,
        address,
        executable,
        json!({"severity":"info","limit":10000}),
    )
    .await;
    assert_eq!(stale["isError"], false, "{stale}");
    assert_eq!(stale["truncated"], false, "{stale}");
    assert_eq!(stale["source_evidence"]["board_state"], "saved_board");
    assert_eq!(stale["live_board_synced"], false);
    assert_eq!(
        stale["source_evidence"]["board_sha256"],
        sha256_hex(saved.as_bytes())
    );
    assert!(
        drc_findings_include(&stale, &uuid),
        "file-only control must actually report the stale UUID: {stale}"
    );
    let result = call(
        tool,
        board,
        address,
        executable,
        json!({"sync_live_board":true,"refill_zones":true,"severity":"info","limit":10000}),
    )
    .await;
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["truncated"], false, "{result}");
    assert_eq!(result["live_board_synced"], true);
    assert_eq!(result["zones_refilled"], true);
    assert_eq!(
        result["source_evidence"]["reason"],
        "live_board_saved_for_drc"
    );
    assert!(
        !drc_findings_include(&result, &uuid),
        "{tool}: deleted UUID survived synchronized DRC"
    );
    let persisted = std::fs::read_to_string(board).unwrap();
    assert!(!persisted.contains(&uuid));
    assert_eq!(
        result["source_evidence"]["board_sha256"],
        sha256_hex(persisted.as_bytes())
    );
    let saved_tree = copperpour_sexp::parse_sexp(&persisted).unwrap();
    let saved_zone = saved_tree
        .find_all("zone")
        .into_iter()
        .find(|zone| zone.find_str("uuid") == Some(zone_id.as_str()))
        .expect("exact newly created zone in saved snapshot");
    assert!(
        saved_zone.find("filled_polygon").is_some(),
        "the filled zone must persist"
    );
    let zones = client
        .get_items(kiapi::common::types::KiCadObjectType::KotPcbZone)
        .unwrap();
    let observed = zones
        .iter()
        .map(|item| kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap())
        .find(|zone| zone.id.as_ref().is_some_and(|id| id.value == zone_id))
        .expect("created zone");
    assert!(
        observed.filled && !observed.filled_polygons.is_empty(),
        "refill must actually compute copper"
    );
    eprintln!("{tool}: verified via removal and zone fill after synchronized DRC");
    client.delete_items(vec![zone_id]).unwrap();
    client.save_board().unwrap();
    uuid
}

fn drc_findings_include(result: &Value, uuid: &str) -> bool {
    result["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| {
            finding["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["uuid"] == uuid)
        })
}

#[tokio::test]
async fn served_drc_never_overwrites_or_deletes_existing_drc_json() {
    for tool in ["run_drc", "get_drc_violations"] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("clock.kicad_pcb");
        std::fs::write(&board, OLD).unwrap();
        let existing_report = board.with_extension("drc.json");
        std::fs::write(&existing_report, b"OLD-REPORT").unwrap();
        let executable = cli_fixture(dir.path(), &board);

        let body = call(tool, &board, "", &executable, json!({})).await;
        assert_eq!(body["isError"], false, "{body}");
        assert_eq!(
            std::fs::read(&existing_report).unwrap(),
            b"OLD-REPORT",
            "{tool} must not overwrite or delete existing <board>.drc.json"
        );
    }
}

/// A stand-in kicad-cli that does with a rules file what KiCad 10 does: its
/// report says nothing of one it cannot parse, here any file with the word
/// `clearanse`, and a probe rule beside a file it loads reports. Each run adds
/// a line to `runs`, and the files beside a probed board are kept.
#[cfg(unix)]
fn rules_cli(seen: &Path) -> std::path::PathBuf {
    cli::test_support::write_script(
        seen,
        "drc-rules",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
             stem=\"${{last%.kicad_pcb}}\"\n\
             echo run >> '{seen}/runs'\n\
             found=\n\
             if grep -q copperpour_probe \"$stem.kicad_dru\" 2>/dev/null; then\n\
             cp \"$stem.kicad_dru\" '{seen}/probe.kicad_dru'\n\
             cp \"$stem.kicad_pro\" '{seen}/probe.kicad_pro' 2>/dev/null\n\
             grep -q clearanse \"$stem.kicad_dru\" || found='{{\"severity\":\"error\",\"type\":\"assertion_failure\",\"description\":\"copperpour_probe\",\"items\":[]}}'\n\
             fi\n\
             printf '{{\"violations\":[%s],\"unconnected_items\":[],\"schematic_parity\":[{{\"severity\":\"warning\",\"type\":\"parity\",\"description\":\"parity\",\"items\":[]}}]}}' \"$found\" > \"$out\"\n",
            seen = seen.display()
        ),
        "",
    )
}

/// A rules file with a fault, which KiCad never writes.
#[cfg(unix)]
const DROPPED_RULES: &str = "(version 1)\n(rule \"typo\"\n  (constraint clearanse (min 1mm)))\n";

/// `board` beside `rules`, checked by the served `tool` with [`rules_cli`]:
/// the answer, and how often the CLI ran.
#[cfg(unix)]
async fn checked_beside(
    tool: &str,
    board: &str,
    rules: &str,
    project: Option<&str>,
    extra: Value,
) -> (Value, usize, tempfile::TempDir, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let path = dir.path().join("clock.kicad_pcb");
    std::fs::write(&path, board).unwrap();
    std::fs::write(path.with_extension("kicad_dru"), rules).unwrap();
    if let Some(project) = project {
        std::fs::write(path.with_extension("kicad_pro"), project).unwrap();
    }
    let body = call(tool, &path, "", &rules_cli(seen.path()), extra).await;
    let runs =
        std::fs::read_to_string(seen.path().join("runs")).map_or(0, |runs| runs.lines().count());
    (body, runs, dir, seen)
}

#[cfg(unix)]
#[tokio::test]
async fn served_drc_says_when_kicad_did_not_load_the_custom_rules() {
    for tool in ["run_drc", "get_drc_violations"] {
        let out = tempfile::tempdir().unwrap();
        let output = out.path().join("report.json");
        let (body, runs, dir, seen) =
            checked_beside(tool, OLD, DROPPED_RULES, None, json!({"output": output})).await;
        assert_eq!(body["isError"], false, "{body}");
        let said = body["custom_rules_diagnostic"].as_str().unwrap();
        let rules = dir.path().join("clock.kicad_dru");
        assert!(said.contains(&rules.display().to_string()), "{said}");
        assert!(said.contains("kicad-cli did not load the file"), "{said}");
        assert!(
            said.contains("rule 'typo', line 2: 'clearanse' is not a constraint type"),
            "{said}"
        );
        assert_eq!(body["outcome"]["status"], "partial", "{body}");
        let report: Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
        assert_eq!(report["custom_rules_diagnostic"], said);
        assert_eq!(runs, 2, "the check and one probe");
        assert_eq!(std::fs::read_to_string(&rules).unwrap(), DROPPED_RULES);

        // A report that could not be verified keeps the diagnostic.
        copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&output);
        let board = dir.path().join("clock.kicad_pcb");
        let failed = call(
            tool,
            &board,
            "",
            &rules_cli(seen.path()),
            json!({"output": output}),
        )
        .await;
        assert_eq!(failed["report_publication"], "unverified", "{failed}");
        assert_eq!(failed["custom_rules_diagnostic"], said);
    }
}

/// A text variable is a fault to Copperpour's check and none to KiCad, which
/// expands it from the project; the probe gets the variables and no other
/// setting of the project.
#[cfg(unix)]
#[tokio::test]
async fn served_drc_says_nothing_of_rules_kicad_loads_despite_the_check() {
    let (body, runs, _dir, seen) = checked_beside(
        "run_drc",
        OLD,
        "(version 1)\n(rule \"var\"\n  (constraint clearance (min ${GAP})))\n",
        Some(r#"{"text_variables":{"GAP":"1mm"},"board":{}}"#),
        json!({}),
    )
    .await;
    assert_eq!(body["custom_rules_diagnostic"], Value::Null, "{body}");
    assert_eq!(body["outcome"]["status"], "complete", "{body}");
    assert_eq!(runs, 2);
    let project: Value =
        serde_json::from_slice(&std::fs::read(seen.path().join("probe.kicad_pro")).unwrap())
            .unwrap();
    assert_eq!(project, json!({"text_variables":{"GAP":"1mm"}}));
}

/// No fault, or no item a rule could act on: kicad-cli runs once.
#[cfg(unix)]
#[tokio::test]
async fn served_drc_probes_only_rules_in_doubt() {
    const NO_ITEMS: &str = "(kicad_pcb (version 20260206))";
    let sound = "(version 1)\n(rule \"gap\"\n  (constraint clearance (min 1mm)))\n";
    for (board, rules) in [(OLD, sound), (NO_ITEMS, DROPPED_RULES)] {
        let (body, runs, _dir, _seen) =
            checked_beside("run_drc", board, rules, None, json!({})).await;
        assert_eq!(body["custom_rules_diagnostic"], Value::Null, "{body}");
        assert_eq!(body["outcome"]["status"], "complete", "{body}");
        assert_eq!(runs, 1);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn served_drc_probes_without_the_creepage_it_skipped() {
    let rules = format!("{DROPPED_RULES}(rule \"mains\"\n  (constraint creepage (min 8mm)))\n");
    let (body, _runs, _dir, seen) =
        checked_beside("run_drc", OLD, &rules, None, json!({"skip_creepage": true})).await;
    assert!(body["custom_rules_diagnostic"].is_string(), "{body}");
    let probed = std::fs::read_to_string(seen.path().join("probe.kicad_dru")).unwrap();
    assert!(!probed.contains("creepage"), "{probed}");
}

/// What cannot be checked is said too: rules that cannot be read, and rules
/// beside a board Copperpour cannot parse.
#[cfg(unix)]
#[tokio::test]
async fn served_drc_says_when_the_custom_rules_cannot_be_checked() {
    let (body, runs, _dir, _seen) =
        checked_beside("run_drc", "(kicad_pcb", DROPPED_RULES, None, json!({})).await;
    let said = body["custom_rules_diagnostic"].as_str().unwrap();
    assert!(said.contains("it could not be checked"), "{said}");
    assert_eq!(body["outcome"]["status"], "partial", "{body}");
    assert_eq!(runs, 1);

    let dir = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = dir.path().join("clock.kicad_pcb");
    std::fs::write(&board, OLD).unwrap();
    std::fs::create_dir(board.with_extension("kicad_dru")).unwrap();
    let body = call("run_drc", &board, "", &rules_cli(seen.path()), json!({})).await;
    let said = body["custom_rules_diagnostic"].as_str().unwrap();
    assert!(said.contains("the file could not be read"), "{said}");
    assert_eq!(body["outcome"]["status"], "partial", "{body}");
}
