//! Whole-catalogue and cross-area contract tests kept in `copperpour-core`
//! because they inspect the complete 27-toolset registry or combine modules
//! that live above `copperpour-tool-api`.

mod outcome_inventory_tests {
    use crate::outcome::ADOPTED_OUTCOME_TOOLS;
    use serde::Deserialize;

    const LEGACY_BASELINE_CEILING: usize = 0;

    #[derive(Debug, Deserialize)]
    struct ReliabilityBaseline {
        schema_version: u32,
        adopted_outcome_tools: Vec<String>,
        legacy_entry_ceiling: usize,
        legacy_entries: Vec<LegacyEntry>,
    }

    #[derive(Debug, Deserialize)]
    struct LegacyEntry {
        id: String,
        paths: Vec<String>,
        rationale: String,
        tracking_issues: Vec<String>,
        removal_criteria: String,
    }

    #[test]
    fn reliability_contract_inventory_is_reviewed_and_bounded() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let inventory_path = root.join("docs/reliability-legacy-inventory.json");
        let bytes = std::fs::read(&inventory_path).unwrap_or_else(|error| {
            panic!(
                "reliability inventory {} must be tracked: {error}",
                inventory_path.display()
            )
        });
        let baseline: ReliabilityBaseline = serde_json::from_slice(&bytes)
            .unwrap_or_else(|error| panic!("{}: {error}", inventory_path.display()));

        assert_eq!(baseline.schema_version, 1, "unknown inventory schema");
        assert_eq!(
            baseline.legacy_entry_ceiling, LEGACY_BASELINE_CEILING,
            "raising tolerated legacy debt requires an explicit guard review"
        );
        assert_eq!(
            baseline.legacy_entries.len(),
            baseline.legacy_entry_ceiling,
            "the ceiling must ratchet down when legacy debt is removed; new debt must not be hidden below an old ceiling"
        );

        let mut adopted = baseline.adopted_outcome_tools;
        adopted.sort();
        let mut expected = ADOPTED_OUTCOME_TOOLS
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        expected.sort();
        assert_eq!(
            adopted, expected,
            "inventory and the code-owned outcome catalogue drifted"
        );
        for tool in ADOPTED_OUTCOME_TOOLS {
            assert!(
                crate::router::registry::ALL_TOOLSETS.iter().any(|toolset| {
                    crate::router::registry::tools_for(toolset.name)
                        .is_some_and(|definitions| definitions.iter().any(|def| def.name == *tool))
                }),
                "adopted outcome tool is no longer served: {tool}"
            );
        }

        let mut ids = std::collections::HashSet::new();
        for entry in baseline.legacy_entries {
            assert!(!entry.id.trim().is_empty(), "legacy entry needs an id");
            assert!(ids.insert(entry.id.clone()), "duplicate id: {}", entry.id);
            assert!(
                !entry.paths.is_empty(),
                "{} needs at least one path",
                entry.id
            );
            assert!(
                !entry.rationale.trim().is_empty(),
                "{} needs a rationale",
                entry.id
            );
            assert!(
                !entry.removal_criteria.trim().is_empty(),
                "{} needs removal criteria",
                entry.id
            );
            assert!(
                !entry.tracking_issues.is_empty(),
                "{} needs a tracking issue",
                entry.id
            );
            for issue in entry.tracking_issues {
                assert!(
                    (issue.starts_with("https://github.com/Copperpour/Copperpour/issues/")
                        || issue.starts_with("https://github.com/mixelpixx/Konnect/issues/"))
                        && issue
                            .rsplit('/')
                            .next()
                            .is_some_and(|number| number.parse::<u64>().is_ok()),
                    "{} has an invalid issue URL: {issue}",
                    entry.id
                );
            }
            for path in entry.paths {
                assert!(
                    root.join(&path).is_file(),
                    "{} names a stale or missing path: {path}",
                    entry.id
                );
            }
        }
    }
}

mod call_tool_policy_catalogue_tests {
    use crate::router::call_tool_policy::*;
    use crate::router::{meta_tools, registry};
    use std::collections::BTreeSet;

    fn registered() -> BTreeSet<&'static str> {
        registry::ALL_TOOLSETS
            .iter()
            .flat_map(|toolset| registry::tools_for(toolset.name).unwrap())
            .map(|tool| tool.name)
            .collect()
    }

    fn set(names: &[&'static str]) -> BTreeSet<&'static str> {
        let unique: BTreeSet<_> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len(), "a name is listed twice");
        unique
    }

    #[test]
    fn every_registered_tool_is_classified() {
        let read_only = set(READ_ONLY_TOOLS);
        let other = set(OTHER_TOOLS);
        let both: Vec<_> = read_only.intersection(&other).collect();
        assert!(both.is_empty(), "on both lists: {both:?}");

        let classified: BTreeSet<_> = read_only.union(&other).copied().collect();
        let unclassified: Vec<_> = registered().difference(&classified).copied().collect();
        assert!(
            unclassified.is_empty(),
            "unclassified tools, see call_tool_policy's module documentation: {unclassified:?}"
        );
    }

    #[cfg(all(feature = "jlcpcb", feature = "freerouting"))]
    #[test]
    fn every_classified_name_is_a_registered_tool() {
        let registered = registered();
        let stale: Vec<_> = READ_ONLY_TOOLS
            .iter()
            .chain(OTHER_TOOLS)
            .filter(|name| !registered.contains(*name))
            .collect();
        assert!(stale.is_empty(), "not registered tools: {stale:?}");
    }

    #[test]
    fn every_meta_tool_is_on_exactly_one_list() {
        let lists = [
            set(READ_ONLY_META_TOOLS),
            set(SESSION_META_TOOLS),
            set(ISSUE_REPORTING_META_TOOLS),
            set(NEVER_THROUGH_CALL_TOOL),
        ];
        let listed: Vec<_> = lists.iter().flatten().copied().collect();
        assert_eq!(set(&listed).len(), listed.len());
        let meta: BTreeSet<String> = meta_tools::meta_tool_descriptions_for(true)
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        let mut expected: BTreeSet<String> = listed.iter().map(|name| name.to_string()).collect();
        if !cfg!(unix) {
            expected.remove("reload_server");
        }
        if !cfg!(feature = "issue-reporting") {
            for name in ISSUE_REPORTING_META_TOOLS {
                expected.remove(*name);
            }
        }
        assert_eq!(meta, expected);
        let registered = registered();
        assert!(listed.iter().all(|name| !registered.contains(name)));
    }
}

mod board_source_catalogue_tests {
    use crate::mcp::handler::McpHandler;
    use crate::router::registry;
    use crate::tools::board_source::*;
    use crate::tools::{BoardAccess, ServerConfig, ToolDef};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn all_registered_tools() -> Vec<ToolDef> {
        registry::ALL_TOOLSETS
            .iter()
            .flat_map(|toolset| registry::tools_for(toolset.name).unwrap_or_default())
            .collect()
    }

    #[test]
    fn reliability_contract_board_access_inventory_is_complete() {
        let tools = all_registered_tools();
        let violations = validate_board_access_inventory(&tools);
        assert!(
            violations.is_empty(),
            "board-access inventory violations ({}):\n  {}",
            violations.len(),
            violations.join("\n  ")
        );

        let board_tools: Vec<&ToolDef> = tools.iter().filter(|t| t.accepts_board_arg()).collect();
        assert!(
            board_tools.len() >= 100,
            "expected at least 100 registered board tools, found {}",
            board_tools.len()
        );
        // Every non-None variant in the inventory is represented by at least one registered tool.
        for variant in [
            BoardAccess::LiveOnly,
            BoardAccess::LivePreferredWithFallback,
            BoardAccess::SavedSnapshot,
            BoardAccess::CliSaved,
            BoardAccess::MixedSource,
            BoardAccess::ClosedBoardOnly,
            BoardAccess::ApplyModeDependent,
            BoardAccess::EditorLifecycle,
            BoardAccess::Unsupported,
        ] {
            assert!(
                board_tools.iter().any(|t| t.board_access == variant),
                "BoardAccess::{variant:?} has no registered tool"
            );
        }
    }

    #[tokio::test]
    async fn served_catalogue_matches_executable_inventory_and_mutators_reject_board_source() {
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("initialize handler with all toolsets");

        let list_reply = handler
            .handle_message(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
            .await
            .expect("tools/list response");
        let list_json = serde_json::to_value(&list_reply).unwrap();
        let served_tools = list_json["result"]["tools"]
            .as_array()
            .expect("served tool list");

        let by_name: BTreeMap<&'static str, BoardAccess> = all_registered_tools()
            .into_iter()
            .map(|tool| (tool.name, tool.board_access))
            .collect();

        let mut served_board_count = 0usize;
        for tool in served_tools {
            let name = tool["name"].as_str().expect("tool name");
            let has_board = tool["inputSchema"].pointer("/properties/board").is_some();
            let Some(&access) = by_name.get(name) else {
                // Meta-tools do not live in ALL_TOOLSETS and must not accept `board`.
                assert!(
                    !has_board,
                    "meta-tool '{name}' unexpectedly accepts 'board'"
                );
                continue;
            };
            if has_board {
                served_board_count += 1;
                assert_ne!(
                    access,
                    BoardAccess::None,
                    "served tool '{name}' accepts 'board' but has BoardAccess::None"
                );
            } else {
                assert_eq!(
                    access,
                    BoardAccess::None,
                    "served tool '{name}' has no 'board' arg but declares BoardAccess::{access:?}"
                );
            }
        }
        assert!(
            served_board_count >= 100,
            "served_board_count={served_board_count}"
        );

        // Mutating tools across every mutating class (LiveOnly, LivePreferredWithFallback,
        // ClosedBoardOnly, ApplyModeDependent) keep their closed schemas and refuse a
        // caller-supplied `board_source` by name before the handler runs.
        for (id, name, extra) in [
            (2, "refill_zones", json!({})),
            (3, "export_specctra_dsn", json!({"output": "out.dsn"})),
            (
                4,
                "copy_routing_pattern",
                json!({
                    "src_x1": 0.0, "src_y1": 0.0, "src_x2": 1.0, "src_y2": 1.0,
                    "dest_x": 2.0, "dest_y": 2.0
                }),
            ),
            (5, "set_design_rules", json!({"min_clearance": 0.2})),
            (
                6,
                "place_component",
                json!({"footprint": "R_0603", "reference": "R1", "x": 1.0, "y": 1.0}),
            ),
            (7, "add_layer", json!({"layer_name": "In1.Cu"})),
            (
                8,
                "place_decoupling_caps",
                json!({"ic_reference": "U1", "capacitor_references": ["C1"]}),
            ),
        ] {
            let mut arguments = extra;
            arguments["board"] = json!("/nonexistent/board.kicad_pcb");
            arguments["board_source"] = json!("saved");
            let request = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            });
            let reply = handler
                .handle_message(request)
                .await
                .expect("tools/call response");
            let parsed = serde_json::to_value(&reply).unwrap();
            assert_eq!(
                parsed["result"]["isError"],
                json!(true),
                "{name} must refuse board_source: {parsed}"
            );
            let body: Value =
                serde_json::from_str(parsed["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(
                body["error"]["kind"],
                json!("invalid_argument"),
                "{name} must refuse board_source as invalid_argument: {body}"
            );
            let message = body["message"].as_str().unwrap_or("");
            assert!(
                message.contains("board_source"),
                "{name} must specifically reject 'board_source', got: {body}"
            );
        }
    }
}

mod live_board_consumer_tests {
    use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
    use std::path::Path;

    fn board(dir: &Path) -> std::path::PathBuf {
        let board = dir.join("board.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        board
    }

    #[tokio::test]
    async fn clean_close_recovers_with_unreachable_ipc() {
        clean_close_recovers_consumers(String::new()).await;
    }

    #[tokio::test]
    async fn clean_close_recovers_when_kicad_reports_the_board_not_open() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other.kicad_pcb");
        std::fs::write(&other, "").unwrap();
        let server = spawn_kicad_holding_board(&other, |_| None);
        clean_close_recovers_consumers(server.address().to_string()).await;
    }

    async fn clean_close_recovers_consumers(endpoint: String) {
        use crate::tools::board_source::{read_board, BoardRead, BoardSource};
        use crate::tools::pcb_board::{
            attempt_ipc_write, refuse_if_board_open_in_kicad, BoardWrite,
        };
        let dir = tempfile::tempdir().unwrap();
        let requested = board(dir.path());
        for consumer in 0..4 {
            let ctx = ctx_talking_to(endpoint.clone());
            let lock = copperpour_sexp::writer::kicad_editor_lock_path(&requested).unwrap();
            std::fs::write(&lock, "lock").unwrap();
            ctx.board_session.observe_live(&requested);
            std::fs::remove_file(&lock).unwrap();
            match consumer {
                0 => assert!(matches!(
                    attempt_ipc_write(&ctx, &requested, "test", |_| Ok(()))
                        .await
                        .unwrap(),
                    BoardWrite::File(_)
                )),
                1 => assert!(refuse_if_board_open_in_kicad(&ctx, &requested, "test")
                    .await
                    .unwrap()
                    .is_none()),
                2 => assert!(matches!(
                    read_board(&ctx, &requested, BoardSource::Auto, "test", |_, _| Ok(()))
                        .await
                        .unwrap(),
                    BoardRead::Saved(_)
                )),
                _ => assert!(matches!(
                    read_board(&ctx, &requested, BoardSource::Live, "test", |_, _| Ok(()))
                        .await
                        .unwrap(),
                    BoardRead::Refused(_)
                )),
            }
        }
    }
}

async fn run_child(command: &mut tokio::process::Command) {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        command.kill_on_drop(true).output(),
    )
    .await
    .expect("test subprocess timed out")
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn scrub_context_records_both_home_and_account_home() {
    const CHILD: &str = "COPPERPOUR_TEST_SCRUB_HOME_CHILD";
    match std::env::var(CHILD).ok() {
        None => {
            let temp = tempfile::tempdir().unwrap();
            let expected = temp.path().display().to_string();
            let account = tempfile::tempdir().unwrap();
            run_child(
                tokio::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "core_contract_tests::scrub_context_records_both_home_and_account_home",
                    ])
                    .env(CHILD, &expected)
                    .env("HOME", account.path())
                    .env(crate::app_dirs::HOME_OVERRIDE, &expected),
            )
            .await;
        }
        Some(expected) => {
            let scrub = crate::issue_reporting::ScrubContext::from_environment(None);
            assert_eq!(scrub.home_dir.as_deref(), Some(expected.as_str()));
            assert!(scrub.account_home_dir.is_some(), "{scrub:?}");
            assert_ne!(scrub.home_dir, scrub.account_home_dir);
            assert_eq!(
                scrub.account_home_dir,
                crate::app_dirs::account_home_dir().map(|home| home.display().to_string())
            );
        }
    }
}

#[cfg(all(unix, feature = "native-bridge"))]
#[tokio::test]
async fn relative_home_cannot_redirect_bridge_registration() {
    const CHILD: &str = "COPPERPOUR_TEST_BRIDGE_HOME_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let cwd = tempfile::tempdir().unwrap();
        run_child(
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "core_contract_tests::relative_home_cannot_redirect_bridge_registration",
                ])
                .current_dir(cwd.path())
                .env(CHILD, "1")
                .env("HOME", "home")
                .env_remove(crate::app_dirs::HOME_OVERRIDE)
                .env("XDG_DATA_HOME", "")
                .env_remove("COPPERPOUR_BRIDGE_DIR"),
        )
        .await;
        return;
    }
    if let Some(root) = crate::native_specctra_bridge::registration_root() {
        assert!(root.is_absolute(), "{root:?}");
    }
}

/// Building `McpHandler::new` and serving a tool call must not write
/// `calls.jsonl` under the user state directory (#1401).
#[tokio::test]
async fn handler_new_does_not_write_user_calls_log() {
    const CHILD: &str = "COPPERPOUR_TEST_HANDLER_NO_USER_LOG";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        run_child(
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "core_contract_tests::handler_new_does_not_write_user_calls_log",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("COPPERPOUR_HOME", home.path())
                .env("HOME", home.path())
                .env("APPDATA", home.path())
                .env("COPPERPOUR_STATE_DIR", state.path()),
        )
        .await;
        assert!(
            !home.path().join(".copperpour").join("logs").exists(),
            "handler wrote under user home dir"
        );
        assert!(
            !home.path().join("copperpour").join("logs").exists(),
            "handler wrote under APPDATA dir"
        );
        assert!(
            !home
                .path()
                .join("Library")
                .join("Application Support")
                .join("copperpour")
                .join("logs")
                .exists(),
            "handler wrote under macOS Application Support dir"
        );
        assert!(
            !state.path().join("logs").exists(),
            "handler wrote under COPPERPOUR_STATE_DIR"
        );
        return;
    }

    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig::default())
        .await
        .unwrap();
    let req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "server_stats",
            "arguments": {}
        }
    });
    let resp = handler.handle_message(req).await.unwrap();
    let parsed = serde_json::to_value(&resp).unwrap();
    let text = parsed["result"]["content"][0]["text"].as_str().unwrap();
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    assert!(
        body.get("log_path").is_none(),
        "McpHandler::new should be in-memory only, got: {body}"
    );
}

#[test]
fn bounded_drc_tool_schemas_refuse_negative_limits_and_accept_integral_floats() {
    for (tool, args) in [
        ("run_drc", serde_json::json!({"board": "missing.kicad_pcb"})),
        (
            "get_drc_violations",
            serde_json::json!({"board": "missing.kicad_pcb"}),
        ),
    ] {
        let def = crate::tools::verification::tools()
            .into_iter()
            .chain(crate::tools::pcb_export::tools())
            .find(|def| def.name == tool)
            .unwrap();
        for (limit, valid) in [
            (serde_json::json!(-1), false),
            (serde_json::json!(1.5), false),
            (serde_json::json!(0), true),
            (serde_json::json!(1.0), true),
        ] {
            let mut args = args.clone();
            args["limit"] = limit;
            assert_eq!(def.input_validator.is_valid(&args), valid, "{tool}: {args}");
        }
    }
}

#[tokio::test]
async fn bounded_drc_tools_refuse_invalid_limits_through_served_dispatch() {
    let config = crate::tools::ServerConfig {
        auto_load_toolsets: true,
        ..Default::default()
    };
    let handler = crate::mcp::handler::McpHandler::new(config).await.unwrap();
    for (tool, args) in [
        ("run_drc", serde_json::json!({"board": "missing.kicad_pcb"})),
        (
            "get_drc_violations",
            serde_json::json!({"board": "missing.kicad_pcb"}),
        ),
    ] {
        for limit in [
            serde_json::json!(-1),
            serde_json::json!(1.5),
            serde_json::json!("1"),
            serde_json::json!(null),
            serde_json::json!(true),
        ] {
            let mut args = args.clone();
            args["limit"] = limit;
            let response = handler
                .handle_message(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {"name": tool, "arguments": args}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            assert_eq!(response["isError"], true, "{tool}: {response}");
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], "limit", "{tool}: {body}");
        }
    }
}
