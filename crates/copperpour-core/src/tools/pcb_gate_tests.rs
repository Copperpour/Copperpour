use super::project_file_writer_tests::{body_of, served_call};
use crate::test_support::MockIpcServer;
use copperpour_ipc::proto::kiapi;
use serde_json::json;
/// A refusal the gate could not classify stays an error that is reported:
/// KiCad rejecting the board binding, and a reply to it without a status,
/// which the update words as a read because it sent no edit.
#[tokio::test]
async fn an_unexpected_board_gate_failure_is_reported() {
    for case in ["rejected", "no status"] {
        let temp = tempfile::tempdir().unwrap();
        let board = temp.path().join("board.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
        let kicad = if case == "rejected" {
            MockIpcServer::spawn("footprint-update-gate", |_| kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsBadRequest as i32,
                    error_message: "the double refuses the command".into(),
                }),
                header: None,
                message: None,
            })
        } else {
            MockIpcServer::spawn("footprint-update-gate", |_| kiapi::common::ApiResponse {
                status: None,
                header: None,
                message: None,
            })
        };
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: kicad.address().into(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        #[cfg(feature = "issue-reporting")]
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
        let before = std::fs::read(&board).unwrap();

        let result = served_call(
            &handler,
            "update_footprints_from_library",
            json!({ "board": board }),
        )
        .await;
        let refused = body_of(&result);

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
