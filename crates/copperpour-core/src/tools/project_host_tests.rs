//! Project file failures through the full catalogue and host reporter.
use crate::tools::ServerConfig;
use serde_json::json;

/// KiCad's own project file (meta version 3), the committed fixture the
/// malformed variants below are derived from.
const KICAD_PROJECT_FIXTURE: &str =
    include_str!("../../tests/fixtures/multichannel_mixer.kicad_pro");

#[tokio::test]
async fn get_project_info_malformed_json_is_malformed_file_through_served_dispatch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pro = dir.path().join("multichannel_mixer.kicad_pro");
    let truncated: String = KICAD_PROJECT_FIXTURE.chars().take(64).collect();
    std::fs::write(&pro, &truncated).unwrap();

    // `served_tool` runs with issue capture on, in an isolated store,
    // and verifies that configuration before the call.
    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], pro.display().to_string());
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.starts_with("malformed_json:"), "{reason}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains(&pro.display().to_string()),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&pro).unwrap(), truncated);
}

#[tokio::test]
async fn get_project_info_non_utf8_is_malformed_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pro = dir.path().join("broken.kicad_pro");
    std::fs::write(&pro, [0xff, 0xfe, 0x00, 0x28]).unwrap();

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], pro.display().to_string());
    assert!(
        body["error"]["reason"].as_str().unwrap().contains("UTF-8"),
        "{body}"
    );
    assert_eq!(std::fs::read(&pro).unwrap(), [0xff, 0xfe, 0x00, 0x28]);
}

#[tokio::test]
async fn get_project_info_non_object_json_is_malformed_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pro = dir.path().join("array_root.kicad_pro");
    std::fs::write(&pro, "[]\n").unwrap();

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], pro.display().to_string());
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("not_a_project:"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&pro).unwrap(), "[]\n");
}

#[tokio::test]
async fn get_project_info_directory_is_invalid_argument() {
    let dir = tempfile::tempdir().expect("tempdir");

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": dir.path() })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "path");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("directory"),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn get_project_info_unreadable_file_is_file_not_found() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let pro = dir.path().join("multichannel_mixer.kicad_pro");
    std::fs::write(&pro, KICAD_PROJECT_FIXTURE).unwrap();
    let original_mode = pro.metadata().unwrap().permissions().mode();
    std::fs::set_permissions(&pro, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&pro).is_ok() {
        // A privileged user (root) reads despite mode 0, so permission
        // denial cannot be staged here; non-root CI legs pin this arm.
        std::fs::set_permissions(&pro, std::fs::Permissions::from_mode(original_mode)).unwrap();
        eprintln!("permission denial unavailable to this user");
        return;
    }

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    std::fs::set_permissions(&pro, std::fs::Permissions::from_mode(original_mode)).unwrap();
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(body["error"]["path"], pro.display().to_string());
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("could not be read"),
        "{body}"
    );
}

#[tokio::test]
async fn get_project_info_nul_in_path_is_invalid_argument() {
    let (is_error, body, captured) = crate::test_support::served_tool(
        "get_project_info",
        json!({ "path": "bad\u{0}name.kicad_pro" }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "path");
    assert!(
        body["error"]["reason"].as_str().unwrap().contains("NUL"),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn get_project_info_symlink_loop_is_file_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pro = dir.path().join("loop.kicad_pro");
    std::os::unix::fs::symlink(&pro, &pro).unwrap();

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(body["error"]["path"], pro.display().to_string());
    assert!(
        body["message"].as_str().unwrap().contains("not found at")
            && body["message"]
                .as_str()
                .unwrap()
                .contains("Too many levels"),
        "{body}"
    );
}

#[tokio::test]
async fn get_project_info_path_through_a_file_is_file_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let regular = dir.path().join("regular.kicad_pro");
    std::fs::write(&regular, "{}\n").unwrap();
    let pro = regular.join("x.kicad_pro");

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(body["error"]["path"], pro.display().to_string());
    // The named-kind wording is pinned on Unix, where opening through a
    // file fails with NotADirectory; on Windows the same call may take
    // the not-found arm, which the kind assertion above still covers.
    #[cfg(unix)]
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("could not be read"),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn get_project_info_overlong_name_is_file_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pro = dir.path().join(format!("{}.kicad_pro", "a".repeat(300)));

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        captured, 0,
        "an expected refusal is not a bug report: {body}"
    );
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(body["error"]["path"], pro.display().to_string());
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("could not be read"),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn get_project_info_socket_is_an_unexpected_handler_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pro = dir.path().join("sock.kicad_pro");
    let _listener = std::os::unix::net::UnixListener::bind(&pro).unwrap();

    let (is_error, body, captured) =
        crate::test_support::served_tool("get_project_info", json!({ "path": pro })).await;
    assert!(is_error, "{body}");
    if cfg!(feature = "issue-reporting") {
        assert_eq!(
            captured, 1,
            "an unexpected failure stays reportable: {body}"
        );
    }
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains(&pro.display().to_string()),
        "{body}"
    );
}

#[tokio::test]
async fn served_file_not_found_reports_absolute_path_across_tool_families() {
    let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds");

    let cwd = std::env::current_dir().unwrap();

    // 1. project family: get_project_info (relative)
    let rel_pro = "missing_sub/test.kicad_pro";
    let res = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "get_project_info", "arguments": { "path": rel_pro } }
        }))
        .await
        .expect("response");
    let text = res.result.unwrap()["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], rel_pro);
    assert_eq!(
        body["error"]["absolute_path"],
        cwd.join(rel_pro).display().to_string()
    );

    // 2. pcb family: update_footprints_from_library (relative board)
    let rel_board = "missing_sub/test.kicad_pcb";
    let res = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "update_footprints_from_library", "arguments": { "board": rel_board, "dry_run": true } }
        }))
        .await
        .expect("response");
    let text = res.result.unwrap()["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], rel_board);
    assert_eq!(
        body["error"]["absolute_path"],
        cwd.join(rel_board).display().to_string()
    );

    // 3. library family: set_symbol_properties (relative library)
    let rel_lib = "missing_sub/test.kicad_sym";
    let res = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "set_symbol_properties", "arguments": { "library_path": rel_lib, "symbol_name": "R", "value": "10k" } }
        }))
        .await
        .expect("response");
    let text = res.result.unwrap()["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], rel_lib);
    assert_eq!(
        body["error"]["absolute_path"],
        cwd.join(rel_lib).display().to_string()
    );

    // 4. verification family: set_erc_severity (relative project)
    let res = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "name": "set_erc_severity",
                "arguments": {
                    "project": rel_pro,
                    "severities": { "single_global_label": "error" }
                }
            }
        }))
        .await
        .expect("response");
    let text = res.result.unwrap()["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], rel_pro);
    assert_eq!(
        body["error"]["absolute_path"],
        cwd.join(rel_pro).display().to_string()
    );

    // 5. meta tools: get_installation_info reports working_directory in runtime
    let res = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "get_installation_info", "arguments": {} }
        }))
        .await
        .expect("response");
    let text = res.result.unwrap()["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        body["runtime"]["working_directory"],
        cwd.display().to_string()
    );
}

/// #1198: a save whose reply never arrives is checked against the file
/// KiCad wrote: a match is the save, a mismatch stays an uncertain outcome
/// that is reported. #1467: so is a save KiCad acknowledged, since it
/// acknowledges a save whose write failed.
#[cfg(all(test, feature = "issue-reporting"))]
mod save_reply_lost_tests {
    use crate::mcp::handler::McpHandler;
    use crate::tools::pcb_board::board_mock::{
        empty_saved_board, spawn_kicad_holding_board_with_reply_override, EMPTY_SAVED_BOARD,
    };
    use crate::tools::ServerConfig;
    use copperpour_ipc::proto::kiapi;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn a_lost_save_reply_is_verified_against_the_saved_file() {
        for (case, on_disk) in [
            ("saved", EMPTY_SAVED_BOARD.to_string()),
            ("blocked", EMPTY_SAVED_BOARD.to_string()),
            (
                "blocked differs",
                EMPTY_SAVED_BOARD.replacen("(kicad_pcb", "(kicad_pcb (paper \"A3\")", 1),
            ),
            (
                "differs",
                EMPTY_SAVED_BOARD.replacen("(kicad_pcb", "(kicad_pcb (paper \"A3\")", 1),
            ),
            // The reply lost is the board lookup inside `save_board`, after
            // the one that names the board, so no save was sent.
            ("lookup lost", EMPTY_SAVED_BOARD.to_string()),
            // KiCad stops answering after the save: the board named before
            // it is the one reported.
            ("silent after save", EMPTY_SAVED_BOARD.to_string()),
            // KiCad is still busy with the save when first asked again.
            ("busy after save", EMPTY_SAVED_BOARD.to_string()),
            // KiCad answers the save, and the file holds the open board.
            ("acknowledged", EMPTY_SAVED_BOARD.to_string()),
            // KiCad answers the save, but the file does not hold the open
            // board, as when KiCad could not write it.
            (
                "acknowledged differs",
                EMPTY_SAVED_BOARD.replacen("(kicad_pcb", "(kicad_pcb (paper \"A3\")", 1),
            ),
        ] {
            // Board lookups answered so far; `lookup lost` loses the second.
            let lookups = Arc::new(AtomicUsize::new(0));
            let busy_once = Arc::new(AtomicBool::new(case == "busy after save"));
            let silent_after_save = case == "silent after save";
            let saves = Arc::new(AtomicUsize::new(0));
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::write(&board, &on_disk).unwrap();
            // The save is delivered; unless the case is acknowledged, its
            // reply carries no status, so its outcome is unknown.
            let kicad = spawn_kicad_holding_board_with_reply_override(
                &board,
                Vec::new(),
                {
                    let saves = saves.clone();
                    let busy_once = busy_once.clone();
                    let lookups = lookups.clone();
                    move |command| {
                        if command.type_url.ends_with("BeginCommit") {
                            return Some(kiapi::common::ApiResponse::default());
                        }
                        let saved = saves.load(Ordering::SeqCst) > 0;
                        // Whatever is asked first after the save, as KiCad
                        // answers any request while it is still writing.
                        if saved && busy_once.swap(false, Ordering::SeqCst) {
                            return Some(kiapi::common::ApiResponse {
                                status: Some(kiapi::common::ApiResponseStatus {
                                    status: kiapi::common::ApiStatusCode::AsBusy as i32,
                                    error_message: "busy".to_string(),
                                }),
                                header: None,
                                message: None,
                            });
                        }
                        let lost = if command.type_url.ends_with("common.commands.SaveDocument") {
                            saves.fetch_add(1, Ordering::SeqCst);
                            !case.starts_with("acknowledged")
                        } else if silent_after_save && saved {
                            true
                        } else {
                            case == "lookup lost"
                                && command.type_url.ends_with("GetOpenDocuments")
                                && lookups.fetch_add(1, Ordering::SeqCst) == 1
                        };
                        lost.then(kiapi::common::ApiResponse::default)
                    }
                },
                empty_saved_board,
            );
            let handler = McpHandler::new(ServerConfig {
                ipc_address: kicad.address().to_string(),
                auto_load_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
            if case.starts_with("blocked") {
                let client = copperpour_ipc::client::KiCadIpcClient::new(kicad.address());
                let error = client.run_commit("lost begin", |_| Ok(())).unwrap_err();
                assert!(error.is::<copperpour_ipc::client::IpcOutcomeUnknown>());
            }

            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 1198, "method": "tools/call",
                    "params": {"name": "save_project", "arguments": {}}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            let text = response["content"][0]["text"].as_str().unwrap();
            if case.starts_with("blocked") {
                assert_eq!(response["isError"], true, "{response}");
                let body: serde_json::Value = serde_json::from_str(text).unwrap();
                assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
                assert!(body["message"].as_str().unwrap().contains("is unresolved"));
                assert_eq!(body["recovery"]["retry_safe"], false);
                assert_eq!(saves.load(Ordering::SeqCst), 0);
                assert!(reporter.list_pending().is_empty());
            } else if case == "lookup lost" {
                assert_eq!(response["isError"], true, "{case}: {response}");
                let body: serde_json::Value = serde_json::from_str(text).unwrap();
                assert_eq!(body["error"]["kind"], "handler_error", "{body}");
                assert_eq!(saves.load(Ordering::SeqCst), 0, "{case}");
                assert_eq!(reporter.list_pending().len(), 1, "{case}");
            } else if case == "silent after save" {
                assert_eq!(response["isError"], true, "{case}: {response}");
                let body: serde_json::Value = serde_json::from_str(text).unwrap();
                assert_eq!(
                    body["error"]["kind"], "mutation_outcome_uncertain",
                    "{body}"
                );
                assert_eq!(body["error"]["operation"], "save_project", "{body}");
                assert_eq!(body["error"]["path"], board.display().to_string(), "{body}");
                assert_eq!(saves.load(Ordering::SeqCst), 1, "{case}");
                assert_eq!(reporter.list_pending().len(), 1, "{case}");
            } else if case == "acknowledged" {
                assert_eq!(response["isError"], false, "{case}: {response}");
                assert_eq!(text, "Board saved successfully.", "{case}");
                assert_eq!(saves.load(Ordering::SeqCst), 1, "{case}");
                assert!(reporter.list_pending().is_empty(), "{case}");
            } else if case == "saved" || case == "busy after save" {
                // The busy answer was given, and waited out.
                assert!(!busy_once.load(Ordering::SeqCst), "{case}");
                assert_eq!(response["isError"], false, "{case}: {response}");
                assert!(
                    text.starts_with(
                        "Board saved successfully. KiCad's reply to the save did not arrive"
                    ),
                    "{case}: {text}"
                );
                assert!(reporter.list_pending().is_empty(), "{case}");
            } else {
                assert_eq!(response["isError"], true, "{case}: {response}");
                let body: serde_json::Value = serde_json::from_str(text).unwrap();
                assert_eq!(
                    body["error"]["kind"], "mutation_outcome_uncertain",
                    "{body}"
                );
                assert_eq!(body["error"]["operation"], "save_project", "{body}");
                assert_eq!(body["error"]["path"], board.display().to_string(), "{body}");
                let reason = body["error"]["reason"].as_str().unwrap();
                assert!(
                    reason.contains("saved PCB does not match the observed live document"),
                    "{body}"
                );
                let answer = if case == "acknowledged differs" {
                    "KiCad acknowledged the save"
                } else {
                    "KiCad's reply to the save did not arrive"
                };
                assert!(reason.starts_with(answer), "{body}");
                assert_eq!(saves.load(Ordering::SeqCst), 1, "{case}");
                assert_eq!(reporter.list_pending().len(), 1, "{case}");
            }
            assert_eq!(sent.load(Ordering::SeqCst), 0, "{case}");
            assert_eq!(std::fs::read_to_string(&board).unwrap(), on_disk, "{case}");
        }
    }
}

/// #521: for an unset or bare-name `kicad_cli`, the viewer renders with the
/// `kicad-cli` that `get_installation_info` reports.
#[cfg(unix)]
#[tokio::test]
async fn viewer_cli_is_the_one_get_installation_info_reports() {
    use copperpour_tools_design::tools::viewer_cli;
    for configured in ["", "kicad-cli"] {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            kicad_cli: configured.into(),
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler.handle_message(json!({"jsonrpc":"2.0", "id":521, "method":"tools/call", "params":{"name":"get_installation_info", "arguments":{}}})).await.unwrap();
        let result = response.result.unwrap();
        assert_ne!(result["isError"], true, "{result}");
        let info: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let reported = info["kicad"]["cli_path"].as_str().unwrap_or("kicad-cli");
        assert_eq!(
            viewer_cli(configured),
            reported,
            "kicad_cli = {configured:?}"
        );
    }
    assert_eq!(
        viewer_cli(" /nonexistent/kicad-cli "),
        "/nonexistent/kicad-cli"
    );
}
