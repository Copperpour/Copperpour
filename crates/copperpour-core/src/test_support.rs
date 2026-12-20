//! Test helpers for `copperpour-core`, re-exporting shared doubles and
//! fixture helpers from `copperpour-tool-api::test_support` and keeping the
//! core-only `isolated_issue_reporter` and full-catalogue `served_tool`.

pub(crate) use copperpour_tool_api::test_support::{MockIpcServer, resolved_dir};

#[cfg(feature = "issue-reporting")]
use std::sync::atomic::Ordering;

pub(crate) fn test_ctx_arc() -> std::sync::Arc<crate::tools::ToolContext> {
    std::sync::Arc::new(ctx_talking_to(String::new()))
}

pub(crate) fn ctx_talking_to(address: String) -> crate::tools::ToolContext {
    crate::tools::ToolContext::new(
        copperpour_tool_api::test_support::board_mock::mock_board_config(address),
        std::sync::Arc::new(crate::router::ToolRouter::new()),
    )
}

pub(crate) async fn served_call(
    handler: &crate::mcp::handler::McpHandler,
    tool: &str,
    arguments: serde_json::Value,
) -> crate::mcp::protocol::CallToolResult {
    copperpour_tool_api::test_support::served_call(handler.as_shared(), tool, arguments).await
}

/// Give `handler` an issue reporter with capture on, automatic sending off,
/// an empty store of its own and a transport that counts what it would send.
#[cfg(feature = "issue-reporting")]
pub(crate) fn isolated_issue_reporter(
    handler: &crate::mcp::handler::McpHandler,
) -> (
    tempfile::TempDir,
    std::sync::Arc<crate::issue_reporting::IssueReporter>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    use crate::issue_reporting::{IssueReporter, IssueReportingConfig};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    struct RecordingTransport(Arc<AtomicUsize>);

    impl sentry::Transport for RecordingTransport {
        fn send_envelope(&self, _: sentry::Envelope) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl sentry::TransportFactory for RecordingTransport {
        fn create_transport(&self, _: &sentry::ClientOptions) -> Arc<dyn sentry::Transport> {
            Arc::new(Self(self.0.clone()))
        }
    }

    let store = tempfile::tempdir().unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let reporter = Arc::new(IssueReporter::with_overrides(
        IssueReportingConfig {
            enabled: true,
            capture: true,
            automatic: false,
        },
        None,
        Some(store.path().to_path_buf()),
        Some(crate::issue_reporting::DEFAULT_SENTRY_DSN.to_string()),
        Some(Arc::new(RecordingTransport(sent.clone()))),
        "stdio".to_string(),
        None,
    ));
    handler.set_issue_reporter(reporter.clone());
    let config = reporter.effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    assert!(reporter.list_pending().is_empty());
    (store, reporter, sent)
}

/// A `tools/call` of `tool` through the full MCP handler, every toolset loaded
/// and issue capture on in a store of its own: whether it answered with
/// `isError`, its answer parsed, and how many issue reports it captured.
pub(crate) async fn served_tool(
    tool: &str,
    arguments: serde_json::Value,
) -> (bool, serde_json::Value, usize) {
    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-served-tool.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, _sent) = isolated_issue_reporter(&handler);
    let result = served_call(&handler, tool, arguments).await;
    #[cfg(feature = "issue-reporting")]
    let captured = reporter.list_pending().len();
    #[cfg(not(feature = "issue-reporting"))]
    let captured = 0;
    (
        result.is_error,
        copperpour_tool_api::test_support::result_json(&result),
        captured,
    )
}

#[cfg(test)]
mod tests {
    /// `docs/TESTING_AND_RELEASE.md`: IPC doubles in core and its tool crates use
    /// `test_support::MockIpcServer`.
    #[test]
    fn no_other_kicad_double_listens_in_this_crate() {
        fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read source dir") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    sources(&path, found);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    found.push(path);
                }
            }
        }
        let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        sources(&crate_dir.join("src"), &mut files);
        sources(&crate_dir.join("tests"), &mut files);
        let shared = crate_dir.join("../copperpour-tool-api/src");
        sources(&shared, &mut files);
        let crates_dir = crate_dir.parent().unwrap();
        let mut tool_crates = Vec::new();
        for entry in std::fs::read_dir(crates_dir).expect("read crates dir") {
            let entry = entry.expect("crate dir entry");
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("copperpour-tools-")
                && entry.file_type().expect("read crate entry type").is_dir()
            {
                tool_crates.push(entry.path());
            }
        }
        assert!(
            !tool_crates.is_empty(),
            "no copperpour-tools-* crate directories found in {crates_dir:?}"
        );
        for extracted in tool_crates
            .into_iter()
            .chain([crates_dir.join("copperpour-routing")])
        {
            sources(&extracted.join("src"), &mut files);
            let tests = extracted.join("tests");
            if tests.try_exists().expect("check integration test dir") {
                sources(&tests, &mut files);
            }
        }
        let mock = shared.join("test_support.rs");
        let hand_rolled: Vec<_> = files
            .iter()
            .filter(|path| **path != mock)
            .filter(|path| {
                std::fs::read_to_string(path)
                    .expect("read source")
                    .contains(concat!("Protocol::", "Rep0"))
            })
            .collect();
        assert!(
            hand_rolled.is_empty(),
            "use test_support::MockIpcServer instead of a Rep0 socket in {hand_rolled:?}"
        );
    }
}
