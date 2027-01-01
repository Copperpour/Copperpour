//! `live_board` of the DRC tools against a mock KiCad 11 that holds
//! `drc_ownership_j1` with the findings KiCad reported for it
//! (`drc_ownership_j1.drc.json`), and the same on a real one (ignored).

use super::drc_live::refused;
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::client::{CheckUnfinished, KiCadIpcClient};
use copperpour_ipc::proto::kiapi::{
    self,
    board::{BoardDesignRules, DrcErrorType, DrcMarker, DrcSeveritySetting},
    common::{
        ApiResponse, ApiResponseStatus, ApiStatusCode,
        tasks::TaskState,
        types::{Kiid, RuleSeverity, Vector2},
    },
};
use copperpour_tool_api::test_support::{
    MockIpcServer, board_mock::spawn_kicad_holding_board_with_reply_override, fixture_path,
    result_json, served_call,
};
use prost::Message;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const TOOLS: [&str; 2] = ["run_drc", "get_drc_violations"];

fn board_text() -> String {
    std::fs::read_to_string(fixture_path("drc_ownership_j1.kicad_pcb")).unwrap()
}

/// The findings of KiCad's report for the board that name items by UUID.
fn reported() -> Vec<Value> {
    let report = std::fs::read_to_string(fixture_path("drc_ownership_j1.drc.json")).unwrap();
    let report: Value = serde_json::from_str(&report).unwrap();
    let mut findings = report["violations"].as_array().unwrap().clone();
    findings.retain(|finding| {
        let items = finding["items"].as_array().unwrap();
        items.iter().all(|item| item["uuid"].is_string())
    });
    assert_eq!(findings.len(), 6);
    findings
}

/// `finding` of a kicad-cli report as KiCad's API gives it.
fn marker(finding: &Value) -> DrcMarker {
    let check = match finding["type"].as_str().unwrap() {
        "copper_edge_clearance" => DrcErrorType::DrcetEdgeClearance,
        "lib_footprint_issues" => DrcErrorType::DrcetLibFootprintIssues,
        "silk_edge_clearance" => DrcErrorType::DrcetSilkEdgeClearance,
        other => panic!("{other}"),
    };
    let severity = match finding["severity"].as_str().unwrap() {
        "error" => RuleSeverity::RsError,
        "warning" => RuleSeverity::RsWarning,
        other => panic!("{other}"),
    };
    let items = finding["items"].as_array().unwrap();
    DrcMarker {
        error_type: check as i32,
        severity: severity as i32,
        description: finding["description"].as_str().unwrap().into(),
        position: Some(Vector2 {
            x_nm: 136_190_000,
            y_nm: 93_375_000,
        }),
        items: items
            .iter()
            .map(|item| Kiid {
                value: item["uuid"].as_str().unwrap().into(),
            })
            .collect(),
        ..Default::default()
    }
}

/// What the mock KiCad does. The default finds what KiCad's report has.
struct Fake {
    violations: Vec<DrcMarker>,
    severities: Vec<(DrcErrorType, RuleSeverity)>,
    ignored_count: i32,
    ends: (TaskState, &'static str),
    refuses: Option<(&'static str, ApiStatusCode)>,
    edited_during_drc: bool,
    without_rules: bool,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            violations: reported().iter().map(marker).collect(),
            severities: vec![
                (DrcErrorType::DrcetClearance, RuleSeverity::RsError),
                (
                    DrcErrorType::DrcetTrackNotCenteredOnVia,
                    RuleSeverity::RsIgnore,
                ),
            ],
            ignored_count: 1,
            ends: (TaskState::TsCompleted, ""),
            refuses: None,
            edited_during_drc: false,
            without_rules: false,
        }
    }
}

struct Setup {
    _here: tempfile::TempDir,
    board: PathBuf,
    handler: McpHandler,
    asked: Arc<Mutex<Vec<prost_types::Any>>>,
    _kicad: MockIpcServer,
}

fn name(command: &prost_types::Any) -> &str {
    command.type_url.rsplit('.').next().unwrap()
}

impl Setup {
    /// The saved board differs from the one KiCad holds, and there is no
    /// kicad-cli: an answer can come from the open board only.
    async fn new(fake: Fake) -> Self {
        let here = tempfile::tempdir().unwrap();
        let board = here.path().join("clock.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb)").unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (seen, refuses) = (Arc::clone(&asked), fake.refuses);
        let _kicad = spawn_kicad_holding_board_with_reply_override(
            &board,
            Vec::new(),
            move |command| {
                seen.lock().unwrap().push(command.clone());
                let (_, status) = refuses.filter(|(refused, _)| *refused == name(command))?;
                Some(ApiResponse {
                    status: Some(ApiResponseStatus {
                        status: status as i32,
                        error_message: "refused".into(),
                    }),
                    header: None,
                    message: None,
                })
            },
            {
                let drc_ran = std::cell::Cell::new(false);
                move |command| answer(&fake, &drc_ran, command)
            },
        );
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            kicad_cli: String::new(),
            ipc_address: _kicad.address().to_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
        Self {
            _here: here,
            board,
            handler,
            asked,
            _kicad,
        }
    }

    async fn check(&self, tool: &str, mut arguments: Value) -> Value {
        arguments["board"] = json!(self.board);
        arguments["live_board"] = json!(true);
        let result = served_call(&self.handler, tool, arguments).await;
        let mut body = result_json(&result);
        body["is_error"] = json!(result.is_error);
        body
    }

    fn asked(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        asked.iter().map(|command| name(command).into()).collect()
    }
}

fn answer(
    fake: &Fake,
    drc_ran: &std::cell::Cell<bool>,
    command: &prost_types::Any,
) -> Option<prost_types::Any> {
    use kiapi::{board::tasks as board_tasks, common::tasks};
    Some(match name(command) {
        "SaveDocumentToString" => {
            let mut contents = board_text();
            if fake.edited_during_drc && drc_ran.get() {
                contents = contents.replacen("(at 140 93.375", "(at 141 93.375", 1);
                assert_ne!(contents, board_text());
            }
            pack_any(
                &kiapi::common::commands::SavedDocumentResponse {
                    document: None,
                    contents,
                },
                "kiapi.common.commands.SavedDocumentResponse",
            )
        }
        "StartDrcTask" => {
            drc_ran.set(true);
            pack_any(
                &tasks::StartTaskResponse::default(),
                "kiapi.common.tasks.StartTaskResponse",
            )
        }
        "GetTaskStatus" => pack_any(
            &tasks::TaskStatusResponse {
                state: fake.ends.0 as i32,
                error_message: fake.ends.1.into(),
            },
            "kiapi.common.tasks.TaskStatusResponse",
        ),
        "GetDrcTaskResult" => pack_any(
            &board_tasks::DrcTaskResult {
                violations: fake.violations.clone(),
                ignored_count: fake.ignored_count,
                excluded_count: 0,
            },
            "kiapi.board.tasks.DrcTaskResult",
        ),
        "GetBoardDesignRules" => pack_any(
            &kiapi::board::commands::BoardDesignRulesResponse {
                rules: (!fake.without_rules).then(|| BoardDesignRules {
                    severities: fake
                        .severities
                        .iter()
                        .map(|(check, severity)| DrcSeveritySetting {
                            rule_type: *check as i32,
                            severity: *severity as i32,
                        })
                        .collect(),
                    ..Default::default()
                }),
                custom_rules_status: 0,
            },
            "kiapi.board.commands.BoardDesignRulesResponse",
        ),
        _ => return None,
    })
}

#[tokio::test]
async fn live_findings_read_as_kicads_report_of_the_same_board() {
    for tool in TOOLS {
        let setup = Setup::new(Fake::default()).await;
        let body = setup.check(tool, json!({})).await;
        assert_eq!(body["is_error"], false, "{tool}: {body:#}");
        let reported = reported();
        let found = body["violations"].as_array().unwrap();
        assert_eq!(found.len(), reported.len());
        for (found, reported) in found.iter().zip(&reported) {
            assert_eq!(found["rule"], reported["type"]);
            assert_eq!(found["severity"], reported["severity"]);
            assert_eq!(found["description"], reported["description"]);
            assert_eq!(found["pos"], json!({ "x": 136.19, "y": 93.375 }));
            let uuids = |finding: &Value| -> Vec<Value> {
                let items = finding["items"].as_array().unwrap();
                items.iter().map(|item| item["uuid"].clone()).collect()
            };
            assert_eq!(uuids(found), uuids(reported));
        }
        // KiCad's report calls this one "Pad 1 [GND] of J1 on F.Cu".
        let pad = &found[0]["items"][1];
        assert_eq!(pad["description"], "pad 1 [GND] of J1", "{pad:#}");
        assert_eq!(pad["owner"]["reference"], "J1");
        assert_eq!(pad["ownership_status"], "resolved");
        assert_eq!(found[4]["items"][0]["description"], "footprint J1 on F.Cu");

        assert_eq!(body["source"], "ipc");
        assert_eq!(body["sources"], json!({ "board": "ipc", "drc": "ipc" }));
        let evidence = &body["source_evidence"];
        assert_eq!(evidence["board_state"], "ipc");
        assert_eq!(evidence["excludes_unsaved_editor_state"], false);
        assert_eq!(body["ignored_checks"], json!(["track_not_centered_on_via"]));
        assert_eq!(body["unconnected_items"], 0);
        // Parity is not run, which is not a checked zero.
        assert_eq!(body["schematic_parity"], Value::Null);
        assert_eq!(body["categories_not_reported"], json!(["schematic_parity"]));
        assert_eq!(body["outcome"]["status"], "partial");

        let asked = setup.asked();
        for change in ["SaveDocument", "RefillZones", "SetBoardDesignRules"] {
            assert!(!asked.iter().any(|name| name == change), "{asked:?}");
        }
        assert_eq!(
            std::fs::read_to_string(&setup.board).unwrap(),
            "(kicad_pcb)"
        );
        let requests = setup.asked.lock().unwrap();
        let start = requests
            .iter()
            .find(|command| name(command) == "StartDrcTask")
            .unwrap();
        let start = kiapi::board::tasks::StartDrcTask::decode(start.value.as_slice()).unwrap();
        assert!(!start.test_schematic_parity, "it can stop at a dialog");
    }
}

#[tokio::test]
async fn unconnected_items_are_counted_apart_and_excluded_findings_left_out() {
    let mut markers = Fake::default().violations;
    markers.truncate(3);
    markers[0].error_type = DrcErrorType::DrcetUnconnectedItems as i32;
    markers[1].severity = RuleSeverity::RsExclusion as i32;
    markers[1].excluded = true;
    // A check of a later KiCad.
    markers[2].error_type = 7777;
    let setup = Setup::new(Fake {
        violations: markers,
        ..Default::default()
    })
    .await;
    let body = setup.check("run_drc", json!({})).await;
    assert_eq!(body["unconnected_items"], 1, "{body:#}");
    assert_eq!(body["design_rule_violations"], 1);
    assert_eq!(
        body["by_rule"],
        json!({
            "unconnected_items": { "errors": 1, "warnings": 0 },
            "unknown_check_7777": { "errors": 1, "warnings": 0 },
        })
    );
}

/// KiCad 11.0.0-rc1 returns such a marker for an assertion of a custom rule
/// with `(severity ignore)`. Its kicad-cli leaves the finding out.
#[tokio::test]
async fn findings_of_an_ignored_rule_are_left_out_beside_the_others() {
    for ignored in [0, 5] {
        let mut fake = Fake::default();
        fake.violations[ignored].error_type = DrcErrorType::DrcetAssertionFailure as i32;
        fake.violations[ignored].severity = RuleSeverity::RsIgnore as i32;
        let setup = Setup::new(fake).await;
        let body = setup.check("run_drc", json!({ "severity": "info" })).await;
        assert_eq!(body["is_error"], false, "{body:#}");
        assert_eq!(body["design_rule_violations"], 5, "{body:#}");
        let mut expected = reported();
        expected.remove(ignored);
        let texts = |findings: &[Value]| -> Vec<Value> {
            let texts = findings
                .iter()
                .map(|finding| finding["description"].clone());
            texts.collect()
        };
        let found = body["violations"].as_array().unwrap();
        assert_eq!(texts(found), texts(&expected));
    }
}

#[tokio::test]
async fn sources_name_the_custom_rules_file_beside_the_board() {
    for tool in TOOLS {
        let setup = Setup::new(Fake::default()).await;
        std::fs::write(setup.board.with_extension("kicad_dru"), "(version 1)\n").unwrap();
        let body = setup.check(tool, json!({})).await;
        assert_eq!(body["is_error"], false, "{tool}: {body:#}");
        assert_eq!(
            body["sources"],
            json!({ "board": "ipc", "drc": "ipc", "custom_rules": "custom_rules_file" })
        );
    }
}

#[tokio::test]
async fn ignored_checks_that_cannot_all_be_named_are_not_listed() {
    let setup = Setup::new(Fake {
        ignored_count: 2,
        ..Default::default()
    })
    .await;
    let body = setup.check("run_drc", json!({})).await;
    assert_eq!(body["ignored_checks"], Value::Null, "{body:#}");
    assert_eq!(
        body["ignored_checks_diagnostic"],
        "KiCad's DRC ignored 2 checks, and 1 of them could be named"
    );
}

#[tokio::test]
async fn the_report_file_says_that_the_open_board_was_checked() {
    let setup = Setup::new(Fake::default()).await;
    let output = setup.board.with_file_name("report.json");
    let body = setup
        .check("run_drc", json!({ "output": output, "limit": 0 }))
        .await;
    assert_eq!(body["is_error"], false, "{body:#}");
    let written = std::fs::read_to_string(output).unwrap();
    let written: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(written["sources"]["board"], "ipc");
    assert_eq!(written["violations"].as_array().unwrap().len(), 6);
}

/// The name fits the limit of 255 bytes, and that of the scratch file beside it
/// does not. So the DRC runs, and only then the write fails.
#[cfg(unix)]
#[tokio::test]
async fn a_live_check_whose_report_cannot_be_written_says_to_repeat_it() {
    let setup = Setup::new(Fake::default()).await;
    let output = setup.board.with_file_name("r".repeat(250));
    let body = setup.check("run_drc", json!({ "output": output })).await;
    assert_eq!(body["is_error"], true, "{body:#}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
    assert_eq!(body["error"]["field"], "output");
    let message = body["message"].as_str().unwrap();
    let expected = "Live DRC completed, but the report was not published: cannot write";
    assert!(message.starts_with(expected), "{message}");
    assert_eq!(body["report_publication"], "refused");
    assert_eq!(body["outcome"]["status"], "partial");
    assert_eq!(
        body["outcome"]["retry"],
        json!({
            "safe": true,
            "scope": "whole_request",
            "instruction": "Correct the output destination and repeat the live check.",
        })
    );
    // No report and no scratch file.
    let files: Vec<_> = std::fs::read_dir(setup.board.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(files, ["clock.kicad_pcb"]);
}

#[tokio::test]
async fn a_live_report_that_cannot_be_verified_is_an_uncertain_write() {
    let setup = Setup::new(Fake::default()).await;
    let output = setup.board.with_file_name("report.json");
    copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&output);
    let body = setup.check("run_drc", json!({ "output": output })).await;
    assert_eq!(body["is_error"], true, "{body:#}");
    let error = &body["error"];
    assert_eq!(error["kind"], "mutation_outcome_uncertain", "{body:#}");
    assert_eq!(error["operation"], "publish_drc_report");
    let message = body["message"].as_str().unwrap();
    assert_eq!(
        message,
        "Live DRC completed, but report publication could not be verified. Inspect the output, \
         then repeat the live check if it does not hold this report."
    );
    assert_eq!(body["report_publication"], "unverified");
    assert_eq!(body["outcome"]["status"], "partial");
    assert_eq!(
        body["outcome"]["retry"],
        json!({
            "safe": false,
            "scope": "inspect_target",
            "instruction": "Inspect the output first; publication may have reached disk. If it \
                            does not hold this report, repeat the live check.",
        })
    );
    // The failure came after the file was replaced.
    let written = std::fs::read_to_string(output).unwrap();
    let written: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(written["sources"]["board"], "ipc");
}

#[tokio::test]
async fn an_answer_of_kicad_that_cannot_be_read_gives_no_result() {
    let mut unknown_severity = Fake::default();
    unknown_severity.violations[5].severity = RuleSeverity::RsUnknown as i32;
    let without_rules = Fake {
        without_rules: true,
        ..Default::default()
    };
    for (fake, reason) in [
        (without_rules, "reply holds no rules"),
        (
            unknown_severity,
            "KiCad reports a finding of severity RS_UNKNOWN",
        ),
    ] {
        let setup = Setup::new(fake).await;
        let output = setup.board.with_file_name("report.json");
        let body = setup.check("run_drc", json!({ "output": output })).await;
        assert_eq!(body["is_error"], true, "{body:#}");
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.starts_with("Cannot check the requested board: "),
            "{message}"
        );
        assert!(message.contains(reason), "{message}");
        assert!(
            message.ends_with(". No DRC result was accepted."),
            "{message}"
        );
        assert_eq!(body["outcome"]["status"], "failed");
        assert_eq!(body["violations"], Value::Null);
        assert!(!output.exists());
    }
}

/// Tested apart from a served call, whose limit is that of all tests here.
#[test]
fn a_drc_that_outlasts_the_limit_is_an_error_that_says_it_may_still_run() {
    let client = KiCadIpcClient::new("ipc:///nonexistent-copperpour-live-drc.sock");
    let limit = std::time::Duration::from_secs(1);
    let answer = refused(
        &client,
        CheckUnfinished {
            check: "DRC",
            limit,
        }
        .into(),
    )
    .unwrap();
    let result = answer.unwrap_err();
    assert!(result.is_error);
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "handler_error", "{body:#}");
    assert_eq!(
        body["message"],
        "Tool error: KiCad may still be running the DRC, which does not change the board: \
         KiCad's DRC had not finished after 1s"
    );
}

#[tokio::test]
async fn a_board_edited_during_the_check_gives_no_result() {
    let setup = Setup::new(Fake {
        edited_during_drc: true,
        ..Default::default()
    })
    .await;
    let body = setup.check("run_drc", json!({})).await;
    assert_eq!(body["error"]["kind"], "conflict", "{body:#}");
    assert_eq!(body["outcome"]["status"], "failed");
}

#[tokio::test]
async fn a_drc_kicad_does_not_run_or_finish_is_refused_with_its_reason() {
    let refusing = |status| Fake {
        refuses: Some(("StartDrcTask", status)),
        ..Default::default()
    };
    let ending = |state, why| Fake {
        ends: (state, why),
        ..Default::default()
    };
    for (fake, kind, message) in [
        (
            refusing(ApiStatusCode::AsUnhandled),
            "unsupported_capability",
            "needs KiCad 11. Use sync_live_board instead",
        ),
        (refusing(ApiStatusCode::AsBusy), "plan_blocked", "refused"),
        (
            ending(TaskState::TsCancelled, "DRC cancelled by user"),
            "plan_blocked",
            "KiCad did not finish its DRC: DRC cancelled by user. The board was not changed.",
        ),
    ] {
        let setup = Setup::new(fake).await;
        let body = setup.check("run_drc", json!({})).await;
        assert_eq!(body["is_error"], true, "{body:#}");
        assert_eq!(body["error"]["kind"], kind, "{body:#}");
        let text = body["message"].as_str().unwrap();
        assert!(text.contains(message), "{text}");
        assert_eq!(body["outcome"]["status"], "failed");
    }
}

#[tokio::test]
async fn options_of_the_saved_file_check_are_refused_before_kicad_is_asked() {
    for field in ["sync_live_board", "refill_zones", "skip_creepage"] {
        let setup = Setup::new(Fake::default()).await;
        let mut arguments = json!({});
        arguments[field] = json!(true);
        let body = setup.check("run_drc", arguments).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
        assert_eq!(body["error"]["field"], field);
        assert_eq!(setup.asked(), [""; 0]);
    }
}

/// Needs a disposable board open in KiCad 11 and that version's kicad-cli.
#[tokio::test]
#[ignore = "requires a disposable board open in KiCad 11 and KICAD_API_SOCKET"]
async fn live_board_drc_agrees_with_kicad_cli_once_the_board_is_saved() {
    // kicad-cli writes its settings files there.
    crate::test_support::without_kicad_profile();
    let var = |name| crate::app_dirs::env_var(name).expect(name);
    let board = PathBuf::from(var("LIVE_KICAD_BOARD"));
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        kicad_cli: var("TEST_KICAD_CLI").into_string().unwrap(),
        ipc_address: std::env::var("KICAD_API_SOCKET").expect("live IPC endpoint"),
        ..Default::default()
    })
    .await
    .unwrap();
    let findings = async |arguments: Value| {
        let body = checked(&handler, &board, arguments).await;
        let mut found: Vec<_> = body["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|finding| {
                let rule = finding["rule"].as_str().unwrap();
                // Only the kicad-cli run has parity, and each KiCad has its
                // own library tables.
                !rule.starts_with("lib_footprint") && rule != "footprint_symbol_mismatch"
            })
            .map(|finding| {
                let items = finding["items"].as_array().unwrap();
                let mut uuids: Vec<_> = items.iter().map(|item| item["uuid"].to_string()).collect();
                uuids.sort();
                (
                    finding["rule"].to_string(),
                    finding["severity"].to_string(),
                    uuids,
                )
            })
            .collect();
        found.sort();
        let mut ignored: Vec<_> = body["ignored_checks"].as_array().unwrap().clone();
        ignored.sort_by_key(Value::to_string);
        (found, ignored)
    };
    let live = findings(json!({ "live_board": true })).await;
    let saved = findings(json!({ "sync_live_board": true })).await;
    eprintln!("{} findings: {:?}", live.0.len(), live.0);
    assert_eq!(live, saved);
}

async fn checked(handler: &McpHandler, board: &Path, mut arguments: Value) -> Value {
    arguments["board"] = json!(board);
    arguments["limit"] = json!(10_000);
    arguments["severity"] = json!("info");
    let result = served_call(handler, "run_drc", arguments).await;
    let body = result_json(&result);
    assert!(!result.is_error, "{body:#}");
    body
}
