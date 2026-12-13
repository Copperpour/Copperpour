//! What the board gate refuses before the update reads the board, through
//! served dispatch (#741).

use super::*;
use crate::test_support::MockIpcServer;
use crate::tools::pcb_board::board_mock::{
    board_document, spawn_kicad_holding_board, spawn_kicad_reporting_documents,
};
use kiapi::common::ApiStatusCode;

/// A KiCad that answers every command with `status`.
fn answering(status: ApiStatusCode) -> MockIpcServer {
    MockIpcServer::spawn("footprint-update-gate", move |_| api_refusal(status))
}

/// A refusal the gate classified keeps its kind and recovery, as an error
/// that is not reported: KiCad never reached, KiCad holding another board,
/// no PCB editor, the board open twice, another board open twice, a board
/// seen live whose KiCad is gone, and KiCad answering `AS_BUSY` or
/// `AS_NOT_READY` when asked for its open board (`plan_blocked`).
#[tokio::test]
async fn a_classified_board_gate_refusal_keeps_its_kind_without_a_report() {
    for case in [
        "unreachable",
        "another board",
        "no pcb editor",
        "open twice",
        "other open twice",
        "lost",
        "busy",
        "not ready",
    ] {
        let (_temp, board, items) = plan_fixture();
        let other = board.with_file_name("other.kicad_pcb");
        std::fs::copy(&board, &other).unwrap();
        let twice = board_document(&board.to_string_lossy());
        let other_twice = board_document(&other.to_string_lossy());
        let (handler, kicad) = match case {
            "unreachable" => (served("").await, None),
            "another board" => {
                let kicad = spawn_kicad_holding_board(&other, |_| None);
                (served(kicad.address()).await, Some(kicad))
            }
            "no pcb editor" => {
                let kicad = answering(ApiStatusCode::AsUnhandled);
                (served(kicad.address()).await, Some(kicad))
            }
            "open twice" => {
                let kicad = spawn_kicad_reporting_documents(vec![twice.clone(), twice], |_| None);
                (served(kicad.address()).await, Some(kicad))
            }
            "other open twice" => {
                let kicad =
                    spawn_kicad_reporting_documents(vec![other_twice.clone(), other_twice], |_| {
                        None
                    });
                (served(kicad.address()).await, Some(kicad))
            }
            "busy" | "not ready" => {
                let kicad = answering(if case == "busy" {
                    ApiStatusCode::AsBusy
                } else {
                    ApiStatusCode::AsNotReady
                });
                (served(kicad.address()).await, Some(kicad))
            }
            _ => {
                let mock = spawn_planner_mock(&board, items[2].clone(), false);
                let handler = served(mock.kicad.address()).await;
                let planned = result_json(&served_call(&handler, json!({ "board": board })).await);
                assert_eq!(planned["status"], "ready", "{planned}");
                drop(mock);
                (handler, None)
            }
        };
        // One report already queued, so a refusal that adds to it shows.
        #[cfg(feature = "issue-reporting")]
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
        #[cfg(feature = "issue-reporting")]
        reporter.capture_tool_error(
            "capture_control",
            "handler_error",
            "synthetic positive control",
            None,
            None,
            Vec::new(),
        );
        let before = std::fs::read(&board).unwrap();

        let result = served_call(&handler, json!({ "board": board })).await;
        let refused = result_json(&result);

        assert!(result.is_error, "{case}: {refused:#}");
        let (kind, recovery) = match case {
            "unreachable" | "another board" => ("editor_unavailable", None),
            "no pcb editor" => ("editor_unavailable", Some("no_pcb_editor_at_endpoint")),
            "open twice" => ("ambiguous_target", Some("ambiguous_document")),
            "other open twice" => (
                "ambiguous_open_board",
                Some("unresolved_document_identities"),
            ),
            "busy" | "not ready" => ("plan_blocked", Some("preflight_refusal")),
            _ => ("unsafe_file_fallback", None),
        };
        assert_eq!(refused["error"]["kind"], kind, "{case}: {refused:#}");
        assert_eq!(
            refused["recovery"]["cause"].as_str(),
            recovery,
            "{case}: {refused:#}"
        );
        let message = refused["diagnostics"][0]["message"].as_str().unwrap();
        match case {
            "unreachable" | "another board" => {
                let premise = refused["error"]["reason"].as_str().unwrap();
                let observed = if case == "unreachable" {
                    "KiCad IPC is unreachable."
                } else {
                    "KiCad is reachable but"
                };
                assert!(premise.starts_with(observed), "{case}: {refused:#}");
                assert!(message.starts_with(premise), "{case}: {message}");
                assert!(message.contains("live-IPC-only"), "{case}: {message}");
            }
            "busy" | "not ready" => {
                let (premise, status, advice) = if case == "busy" {
                    (
                        "KiCad is busy (AS_BUSY)",
                        "AS_BUSY",
                        "Finish the dialog, tool or zone fill that holds it, then retry.",
                    )
                } else {
                    (
                        "KiCad is not ready (AS_NOT_READY)",
                        "AS_NOT_READY",
                        "Wait until it has started, closing any startup dialog, then retry.",
                    )
                };
                assert!(
                    message.starts_with(premise) && message.ends_with(advice),
                    "{case}: {message}"
                );
                assert_eq!(
                    refused["error"]["operation"],
                    "update_footprints_from_library"
                );
                assert_eq!(refused["error"]["reasons"], json!([message]));
                assert_eq!(refused["recovery"]["evidence"]["status"], status);
                assert_eq!(refused["recovery"]["mutation_outcome"], "none");
            }
            // The gate's message, not its whole response as text.
            _ => {
                assert!(
                    !message.starts_with('{') && !message.is_empty(),
                    "{case}: {refused:#}"
                );
                match case {
                    "open twice" => {
                        // The candidates are labelled by resolved path.
                        let label = crate::test_support::resolved_dir(board.parent().unwrap())
                            .join(board.file_name().unwrap());
                        let label = label.to_string_lossy();
                        assert_eq!(refused["error"]["candidates"], json!([label, label]));
                    }
                    "lost" => {
                        assert_eq!(refused["error"]["reason"], "board_previously_observed_live");
                        assert_eq!(refused["error"]["path"], board.display().to_string());
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(refused["coverage"]["transport"], "live_kicad_ipc", "{case}");
        assert_eq!(refused["status"], "conflict");
        assert_eq!(refused["diagnostics"][0]["code"], "preflight_conflict");
        assert_eq!(refused["outcome"]["status"], "failed");
        assert_eq!(refused["outcome"]["source"], "unresolved");
        assert_eq!(refused["outcome"]["retry"]["scope"], "whole_request");
        assert_eq!(std::fs::read(&board).unwrap(), before, "{case}");
        assert_eq!(std::fs::read(&other).unwrap(), before, "{case}");
        #[cfg(feature = "issue-reporting")]
        {
            let reports = reporter.list_pending();
            assert_eq!(reports.len(), 1, "{case}: {refused:#}");
            assert_eq!(reports[0].count, 1, "{case}: {refused:#}");
            assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
        drop(kicad);
    }
}

/// A refusal the gate could not classify stays an error that is reported:
/// KiCad rejecting the board binding, and a reply to it without a status,
/// which the update words as a read because it sent no edit.
#[tokio::test]
async fn an_unexpected_board_gate_failure_is_reported() {
    for case in ["rejected", "no status"] {
        let (_temp, board, _) = plan_fixture();
        let kicad = if case == "rejected" {
            answering(ApiStatusCode::AsBadRequest)
        } else {
            MockIpcServer::spawn("footprint-update-gate", |_| kiapi::common::ApiResponse {
                status: None,
                header: None,
                message: None,
            })
        };
        let handler = served(kicad.address()).await;
        #[cfg(feature = "issue-reporting")]
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
        let before = std::fs::read(&board).unwrap();

        let result = served_call(&handler, json!({ "board": board })).await;
        let refused = result_json(&result);

        assert!(result.is_error, "{case}: {refused:#}");
        let message = refused["diagnostics"][0]["message"].as_str().unwrap();
        if case == "rejected" {
            assert_eq!(refused["error"]["kind"], "handler_error", "{refused:#}");
            assert_eq!(refused["recovery"]["evidence"]["status"], "AS_BAD_REQUEST");
            assert_eq!(refused["recovery"]["mutation_outcome"], "none");
            assert!(
                refused["recovery"]["observed"]
                    .as_str()
                    .unwrap()
                    .contains("no edit was sent"),
                "{refused:#}"
            );
            assert!(
                message.starts_with("KiCad rejected the request that identifies the open board"),
                "{message}"
            );
        } else {
            assert!(refused.get("error").is_none(), "{refused:#}");
            assert!(
                message.starts_with("KiCad did not return a usable reply")
                    && message.contains("No edits were sent")
                    && message.contains("missing its status")
                    && !message.contains("Do not retry the mutation"),
                "{message}"
            );
        }
        assert_eq!(refused["status"], "conflict");
        assert_eq!(refused["outcome"]["status"], "failed");
        assert_eq!(std::fs::read(&board).unwrap(), before);
        #[cfg(feature = "issue-reporting")]
        {
            let reports = reporter.list_pending();
            assert_eq!(reports.len(), 1, "{case}: {refused:#}");
            assert_eq!(
                reports[0].payload.tool.as_deref(),
                Some("update_footprints_from_library")
            );
            // Fingerprinted from what the caller was told.
            let told = if case == "rejected" {
                refused["error"]["reason"].as_str().unwrap()
            } else {
                message
            };
            let fingerprint = crate::issue_reporting::message_fingerprint(told);
            assert!(
                reports[0].payload.summary.contains(&fingerprint),
                "{}",
                reports[0].payload.summary
            );
            assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
    }
}

/// KiCad refusing the update's planning read as busy is `plan_blocked`
/// (#1251); any other status keeps the conflict it had.
#[tokio::test]
async fn kicad_refusing_the_planning_read_as_busy_blocks_the_update() {
    let (result, refused, sent) =
        refused_after_the_gate(FaultyReply::RefusedInventory(ApiStatusCode::AsBusy)).await;
    assert_plan_blocked(
        &result,
        &refused,
        "KiCad is busy (AS_BUSY), so the footprint library update could not read the live \
         board for planning: ",
        "AS_BUSY",
        "Finish the dialog, tool or zone fill that holds it, then retry.",
    );
    assert_eq!(sent.begin_count, 0);

    let (result, refused, _) =
        refused_after_the_gate(FaultyReply::RefusedInventory(ApiStatusCode::AsBadRequest)).await;
    assert!(!result.is_error, "{refused:#}");
    assert!(refused.get("error").is_none(), "{refused:#}");
    let message = refused["diagnostics"][0]["message"].as_str().unwrap();
    assert!(message.ends_with("(AS_BAD_REQUEST)"), "{message}");
}

/// KiCad refusing the apply's `BeginCommit` with `AS_BUSY` or `AS_NOT_READY`
/// is `plan_blocked` (#1251).
#[tokio::test]
async fn kicad_refusing_the_commit_as_unready_blocks_the_update() {
    for (status, name, cause, advice) in [
        (
            ApiStatusCode::AsBusy,
            "AS_BUSY",
            "KiCad is busy",
            "Finish the dialog, tool or zone fill that holds it, then retry.",
        ),
        (
            ApiStatusCode::AsNotReady,
            "AS_NOT_READY",
            "KiCad is not ready",
            "Wait until it has started, closing any startup dialog, then retry.",
        ),
    ] {
        let (result, refused, sent) =
            refused_after_the_gate(FaultyReply::RefusedBegin(status)).await;
        assert_plan_blocked(
            &result,
            &refused,
            &format!("{cause} ({name}), so the footprint library update was not applied: "),
            name,
            advice,
        );
        assert_eq!(sent.begin_count, 1, "{name}");
        assert!(sent.update_batches.is_empty(), "{name}");
        assert!(sent.commit_actions.is_empty(), "{name}");
    }
}

/// KiCad refusing the apply's `UpdateItems` as busy, then dropping the
/// commit, is `plan_blocked` (#1251).
#[tokio::test]
async fn kicad_refusing_the_update_as_busy_blocks_it_after_the_drop() {
    let (result, refused, sent) =
        refused_after_the_gate(FaultyReply::RefusedUpdate(ApiStatusCode::AsBusy)).await;
    assert_plan_blocked(
        &result,
        &refused,
        "KiCad is busy (AS_BUSY), so the footprint library update was not applied: ",
        "AS_BUSY",
        "Finish the dialog, tool or zone fill that holds it, then retry.",
    );
    assert_eq!(sent.update_batches, [1]);
    assert_eq!(
        sent.commit_actions,
        [kiapi::common::commands::CommitAction::CmaDrop]
    );
}

/// The update's reply when the double answers the board binding, as KiCad
/// 10.0.8 does while busy, and refuses the footprint read of a dry run, or the
/// `BeginCommit` or `UpdateItems` of an apply planned beforehand, as `fault`
/// says. Checks that the board file is unchanged, no commit was published and
/// nothing was reported; returns what the double was sent.
async fn refused_after_the_gate(
    fault: FaultyReply,
) -> (
    crate::mcp::protocol::CallToolResult,
    serde_json::Value,
    MutationCapture,
) {
    let call = |handler, arguments| {
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            served_call(handler, arguments),
        )
    };
    let (_temp, board, items) = plan_fixture();
    let mock = spawn_planner_mock(&board, items[2].clone(), false);
    let handler = served(mock.kicad.address()).await;
    let mut arguments = json!({ "board": board });
    if !matches!(fault, FaultyReply::RefusedInventory(_)) {
        let planned = result_json(&call(&handler, arguments.clone()).await.unwrap());
        assert_eq!(planned["status"], "ready", "{planned}");
        arguments["dry_run"] = json!(false);
        arguments["expected_plan_revision"] = planned["plan_revision"].clone();
    }
    *mock.faulty_reply.lock().unwrap() = Some(fault);
    // One report already queued, so a refusal that adds to it shows.
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    #[cfg(feature = "issue-reporting")]
    reporter.capture_tool_error(
        "capture_control",
        "handler_error",
        "synthetic positive control",
        None,
        None,
        Vec::new(),
    );
    let before = std::fs::read(&board).unwrap();

    let result = call(&handler, arguments).await.expect("the update answers");
    let refused = result_json(&result);

    assert_eq!(std::fs::read(&board).unwrap(), before, "{refused:#}");
    let capture = std::mem::take(&mut *mock.capture.lock().unwrap());
    assert!(
        !capture
            .commit_actions
            .contains(&kiapi::common::commands::CommitAction::CmaCommit),
        "{refused:#}"
    );
    #[cfg(feature = "issue-reporting")]
    {
        let reports = reporter.list_pending();
        assert_eq!(reports.len(), 1, "{refused:#}");
        assert_eq!(reports[0].count, 1, "{refused:#}");
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
    (result, refused, capture)
}

/// `refused` is the `plan_blocked` refusal for KiCad answering `status`, its
/// diagnostic starting with `premise` and ending with `advice`.
fn assert_plan_blocked(
    result: &crate::mcp::protocol::CallToolResult,
    refused: &serde_json::Value,
    premise: &str,
    status: &str,
    advice: &str,
) {
    assert!(result.is_error, "{refused:#}");
    assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused:#}");
    assert_eq!(
        refused["error"]["operation"],
        "update_footprints_from_library"
    );
    let message = refused["diagnostics"][0]["message"].as_str().unwrap();
    assert!(
        message.starts_with(premise) && message.ends_with(advice),
        "{message}"
    );
    assert_eq!(refused["error"]["reasons"], json!([message]));
    assert_eq!(refused["diagnostics"][0]["code"], "preflight_conflict");
    assert_eq!(refused["recovery"]["evidence"]["status"], status);
    assert_eq!(refused["recovery"]["mutation_outcome"], "none");
    assert_eq!(refused["status"], "conflict");
    assert_eq!(refused["outcome"]["status"], "failed");
    assert_eq!(refused["outcome"]["source"], "live_editor");
    assert_eq!(refused["outcome"]["retry"]["scope"], "whole_request");
}
