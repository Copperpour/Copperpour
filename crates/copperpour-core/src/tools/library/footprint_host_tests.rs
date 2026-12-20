//! Full-host lock conflicts and issue capture for the footprint editor.
use serde_json::json;
use std::path::PathBuf;

#[tokio::test]
async fn served_edit_footprint_pad_missing_file_is_file_not_found_without_an_issue_report() {
    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;
    let handler = McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Missing.kicad_mod");
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1395, "method": "tools/call",
            "params": {"name": "edit_footprint_pad", "arguments": {
                "footprint_path": path.display().to_string(),
                "pad_number": "1",
                "width": 1.3
            }}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(response["isError"], true, "{response}");
    let body: serde_json::Value =
        serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(body["error"]["path"], path.display().to_string(), "{body}");
    #[cfg(feature = "issue-reporting")]
    {
        assert!(
            reporter.list_pending().is_empty(),
            "an expected refusal must not be captured: {:?}",
            reporter.list_pending()
        );
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
    assert!(
        !path.exists(),
        "a refused call must not create the footprint"
    );
}

/// #1395's reported failure: the message fingerprint is Windows
/// `AlreadyExists` (os error 183) from creating the lock directory when
/// a regular file sits where it belongs. Served, that now answers a
/// `conflict` naming the lock directory — for `edit_footprint_pad` and
/// for a sibling footprint tool alike — with no issue report, where a
/// broken state root previously answered `handler_error`, or (for a
/// missing-looking state root) `file_not_found` about an existing file.
/// `COPPERPOUR_STATE_DIR` is process-wide, so each scenario runs in a
/// child test process with its own state directory.
#[tokio::test]
async fn served_edit_footprint_pad_with_unusable_lock_directory_is_conflict_without_an_issue_report()
 {
    const CHILD: &str = "COPPERPOUR_TEST_LOCK_DIR_CHILD";
    const FOOTPRINT_ENV: &str = "COPPERPOUR_TEST_LOCK_FOOTPRINT";
    const TEST_PATH: &str = "tools::library::footprint_host_tests::served_edit_footprint_pad_with_unusable_lock_directory_is_conflict_without_an_issue_report";

    if std::env::var_os(CHILD).is_none() {
        const SOCKET: &str = include_str!("../../../tests/fixtures/socket_kicad10.kicad_mod");
        let dir = tempfile::tempdir().unwrap();
        let footprint = dir.path().join("Socket.kicad_mod");
        std::fs::write(&footprint, SOCKET).unwrap();

        // A regular file where the lock directory belongs.
        let locks_file_state = dir.path().join("state-locks-file");
        std::fs::create_dir_all(&locks_file_state).unwrap();
        std::fs::write(locks_file_state.join("locks"), "not a directory").unwrap();
        // A state root under a regular file, so it cannot be created.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "not a directory").unwrap();
        let under_file_state = blocker.join("state");

        for state_dir in [&locks_file_state, &under_file_state] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST_PATH, "--nocapture"])
                .env(CHILD, "1")
                .env(FOOTPRINT_ENV, &footprint)
                .env("COPPERPOUR_STATE_DIR", state_dir)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "state dir {}:\n{stdout}\n{}",
                state_dir.display(),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert_eq!(
            std::fs::read_to_string(&footprint).unwrap(),
            SOCKET,
            "refused calls must not rewrite the footprint"
        );
        return;
    }

    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;
    let footprint =
        PathBuf::from(std::env::var(FOOTPRINT_ENV).expect("parent names the footprint"));
    let before = std::fs::read(&footprint).unwrap();
    let lock_directory = std::env::var_os("COPPERPOUR_STATE_DIR")
        .map(PathBuf::from)
        .expect("parent sets the state directory")
        .join("locks");
    let shown_lock = copperpour_sexp::paths::display_path(&lock_directory);

    let handler = McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

    let call = |id: u64, name: &str, arguments: serde_json::Value| {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        })
    };
    for (id, name, arguments) in [
        (
            1395,
            "edit_footprint_pad",
            json!({
                "footprint_path": footprint.display().to_string(),
                "pad_number": "1",
                "width": 1.3
            }),
        ),
        (
            1396,
            "set_footprint_graphics",
            json!({
                "footprint_path": footprint.display().to_string(),
                "selector": {"layer": "F.SilkS"},
                "mode": "delete"
            }),
        ),
    ] {
        let response = handler
            .handle_message(call(id, name, arguments))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(response["isError"], true, "{name}: {response}");
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["kind"], "conflict", "{name}: {body}");
        assert_eq!(
            body["error"]["paths"],
            json!([shown_lock]),
            "{name}: {body}"
        );
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(&shown_lock), "{name}: {message}");
        assert!(
            message.contains("COPPERPOUR_STATE_DIR"),
            "{name}: {message}"
        );
    }
    #[cfg(feature = "issue-reporting")]
    {
        assert!(
            reporter.list_pending().is_empty(),
            "an expected refusal must not be captured: {:?}",
            reporter.list_pending()
        );
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
    assert_eq!(
        std::fs::read(&footprint).unwrap(),
        before,
        "refused calls must not rewrite the footprint"
    );
}
