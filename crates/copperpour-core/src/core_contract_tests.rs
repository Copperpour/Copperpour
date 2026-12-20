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
    use serde_json::{Value, json};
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
        use crate::tools::board_source::{BoardRead, BoardSource, read_board};
        use crate::tools::pcb_board::{
            BoardWrite, attempt_ipc_write, refuse_if_board_open_in_kicad,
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
                1 => assert!(
                    refuse_if_board_open_in_kicad(&ctx, &requested, "test")
                        .await
                        .unwrap()
                        .is_none()
                ),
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

/// Cross-area library + schematic integration test moved from
/// `copperpour-tools-library::tools::library::symbol_tests` so library crate
/// tests stay independent of schematic toolsets.
#[tokio::test]
async fn off_grid_symbol_pin_misses_grid_snapped_power_symbol_while_on_grid_connects() {
    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let serve = |name: &'static str, arguments: serde_json::Value| {
        let handler = &handler;
        async move {
            let response = handler
                .handle_message(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 43,
                    "method": "tools/call",
                    "params": {
                        "name": name,
                        "arguments": arguments
                    }
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            assert_ne!(response["isError"], true, "{name}: {response}");
            serde_json::from_str::<serde_json::Value>(
                response["content"][0]["text"].as_str().unwrap(),
            )
            .unwrap()
        }
    };

    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("power_on_pin_kicad10.kicad_pro");
    std::fs::write(&proj, "{}\n").unwrap();
    let sch = dir.path().join("power_on_pin_kicad10.kicad_sch");
    std::fs::write(
        &sch,
        include_str!("../tests/fixtures/power_on_pin_kicad10.kicad_sch"),
    )
    .unwrap();
    let lib = dir.path().join("local.kicad_sym");

    let on = serve(
        "create_symbol",
        serde_json::json!({
            "library_path": lib,
            "name": "OnGrid",
            "reference_prefix": "U",
            "pins": [
                {"number": "1", "name": "GND", "type": "power_in", "x": -10.16, "y": 0.0, "angle": 0, "length": 2.54},
                {"number": "2", "name": "OUT", "type": "output", "x": 10.16, "y": 0.0, "angle": 180, "length": 2.54}
            ]
        }),
    )
    .await;
    assert!(on.get("warnings").is_none(), "on-grid must not warn: {on}");

    let off = serve(
        "create_symbol",
        serde_json::json!({
            "library_path": lib,
            "name": "OffGrid",
            "reference_prefix": "U",
            "pins": [
                {"number": "1", "name": "GND", "type": "power_in", "x": -10.34, "y": 0.0, "angle": 0, "length": 2.54},
                {"number": "2", "name": "OUT", "type": "output", "x": 10.16, "y": 0.0, "angle": 180, "length": 2.54}
            ]
        }),
    )
    .await;
    assert!(
        off["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|s| s.as_str().unwrap_or("").contains("1.27"))),
        "off-grid must warn: {off}"
    );

    serve(
        "register_symbol_library",
        serde_json::json!({
            "nickname": "Local",
            "library_path": lib,
            "scope": "project",
            "project": proj
        }),
    )
    .await;

    serve(
        "batch_place_components",
        serde_json::json!({
            "schematic": sch,
            "components": [
                {"lib_id": "Local:OnGrid", "reference": "U10", "value": "OnGrid", "x": 203.2, "y": 101.6},
                {"lib_id": "Local:OffGrid", "reference": "U11", "value": "OffGrid", "x": 254.0, "y": 101.6}
            ]
        }),
    )
    .await;

    serve(
        "add_power_symbol",
        serde_json::json!({ "schematic": sch, "power_net": "GND", "x": 193.04, "y": 101.6 }),
    )
    .await;
    serve(
        "add_power_symbol",
        serde_json::json!({ "schematic": sch, "power_net": "GND", "x": 243.66, "y": 101.6 }),
    )
    .await;

    let u10_net = serve(
        "get_pin_net_name",
        serde_json::json!({ "schematic": sch, "reference": "U10", "pin_number": "1" }),
    )
    .await;
    assert_eq!(
        u10_net["net"],
        serde_json::json!("GND"),
        "on-grid U10.1 must connect: {u10_net}"
    );

    let u11_net = serve(
        "get_pin_net_name",
        serde_json::json!({ "schematic": sch, "reference": "U11", "pin_number": "1" }),
    )
    .await;
    assert!(
        u11_net["net"].is_null(),
        "off-grid U11.1 must miss the grid-snapped GND symbol: {u11_net}"
    );
}

/// Cross-area library + schematic integration test moved from
/// `copperpour-tools-library::tools::symbol_fields::flags_tests`.
#[tokio::test]
async fn a_placed_derived_symbol_takes_the_attributes_get_symbol_info_reports() {
    const LIBRARY: &str = include_str!("../tests/fixtures/symbol_flags_kicad10.kicad_sym");
    let root_header = "\t(symbol \"1N4001\"\n\t\t(pin_numbers\n\t\t\t(hide yes)\n\t\t)\n\t\t(pin_names\n\t\t\t(hide yes)\n\t\t)\n\t\t(exclude_from_sim no)\n\t\t(in_bom yes)\n\t\t(on_board ";
    let root_off_board = LIBRARY.replacen(
        &format!("{root_header}yes)"),
        &format!("{root_header}no)"),
        1,
    );
    assert_ne!(root_off_board, LIBRARY, "1N4001's header not found");
    let middle_hdr = "\t(symbol \"1N4933\"\n\t\t(extends \"1N4001\")\n";
    let hand_edited_chain = root_off_board.replacen(
        middle_hdr,
        &format!(
            "{middle_hdr}\t\t(exclude_from_sim yes)\n\t\t(in_bom no)\n\t\t(in_pos_files no)\n"
        ),
        1,
    );
    assert_ne!(
        hand_edited_chain, root_off_board,
        "1N4933's header not found"
    );

    let served_call = |name: &'static str, arguments: serde_json::Value| async move {
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: "ipc:///nonexistent-copperpour-test-1081.sock".to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reply = handler
            .handle_message(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1081,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }))
            .await
            .unwrap();
        let result = reply.result.expect("tools/call returned a JSON-RPC result");
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        let parsed = serde_json::from_str::<serde_json::Value>(text)
            .unwrap_or_else(|_| serde_json::json!({ "text": text }));
        (is_error, parsed)
    };

    let off_board = serde_json::json!({ "exclude_from_sim": false, "in_bom": true, "on_board": false, "in_pos_files": true });
    let defaults = serde_json::json!({ "exclude_from_sim": false, "in_bom": true, "on_board": true, "in_pos_files": true });
    let middle = serde_json::json!({ "exclude_from_sim": true, "in_bom": false, "on_board": true, "in_pos_files": false });

    for (content, symbol, expected) in [
        (&root_off_board, "1N4933", &off_board),
        (&root_off_board, "1N4934", &defaults),
        (&hand_edited_chain, "1N4933", &off_board),
        (&hand_edited_chain, "1N4934", &middle),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Flags.kicad_sym");
        std::fs::write(&path, content).unwrap();
        let (refused, info) = served_call(
            "get_symbol_info",
            serde_json::json!({ "library_path": path, "symbol_name": symbol }),
        )
        .await;
        assert!(!refused, "{info}");
        assert_eq!(&info["attributes"], expected, "{symbol}: {info}");

        let sheet = dir.path().join("dnp_kicad10.kicad_sch");
        std::fs::write(
            &sheet,
            include_str!("../tests/fixtures/dnp_kicad10.kicad_sch"),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"Flags\") (type \"KiCad\") (uri \"${KIPRJMOD}/Flags.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();
        let (refused, reply) = served_call(
            "add_schematic_component",
            serde_json::json!({
                "schematic": sheet,
                "lib_id": format!("Flags:{symbol}"),
                "reference": "D90",
                "x": 152.4,
                "y": 152.4,
            }),
        )
        .await;
        assert!(!refused, "{reply}");
        let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(&sheet).unwrap()).unwrap();
        let placed = tree
            .children()
            .unwrap()
            .iter()
            .find(|node| {
                node.head() == Some("symbol")
                    && node.find_str("lib_id") == Some(format!("Flags:{symbol}").as_str())
            })
            .expect("the placed symbol")
            .clone();
        let mut attributes = serde_json::Map::new();
        for (flag, default) in copperpour_schematic_editor::library::SYMBOL_FLAGS {
            let value = placed
                .find(flag)
                .and_then(|node| node.get(1))
                .and_then(copperpour_sexp::SexpNode::as_str)
                .map_or(default, |value| value == "yes");
            attributes.insert(flag.to_string(), serde_json::json!(value));
        }
        assert_eq!(
            &serde_json::Value::Object(attributes),
            expected,
            "{symbol} placed"
        );
    }
}

/// Pending-report `repeat_count` deduplication for `route_specctra_dsn`
/// missing/old Java refusals; kept in `copperpour-core` because
/// `PendingReportStore` lives here rather than in `copperpour-routing`.
#[cfg(all(unix, feature = "freerouting", feature = "issue-reporting"))]
#[test]
fn served_route_specctra_dsn_refuses_missing_or_old_java_dedup() {
    use crate::test_support::isolated_issue_reporter;
    use copperpour_tool_api::test_support::write_executable_script;

    let _env = copperpour_routing::java_runtime::JAVA_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let jar = crate::autorouting::freerouting::test_java_25_jar(temp.path());
    let dsn = temp.path().join("board.dsn");
    std::fs::write(
        &dsn,
        include_bytes!("../tests/fixtures/specctra_stock_roundrect.native-kicad-10.dsn"),
    )
    .unwrap();
    let output_dir = temp.path().join("output");
    let ses = output_dir.join("board.ses");
    let jdk = temp.path().join("jdk");
    let java = jdk.join("bin/java");
    std::fs::create_dir_all(java.parent().unwrap()).unwrap();

    let previous = std::env::var_os("JAVA_HOME");
    // SAFETY: serialized by `JAVA_ENV_LOCK` for the duration of this test.
    unsafe { std::env::set_var("JAVA_HOME", &jdk) };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (counts, total_captured, sent) = rt.block_on(async {
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let (_store, reporter, sent) = isolated_issue_reporter(&handler);
        let route = |ses: &std::path::Path| {
            handler.handle_message(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "route_specctra_dsn",
                    "arguments": { "dsn_path": dsn, "ses_output_path": ses, "jar_path": jar }
                }
            }))
        };
        let write_java = |release, status| {
            write_executable_script(
                &java,
                format!(
                    "#!/bin/sh\n\
                     for last; do :; done\n\
                     if [ \"$last\" = -version ]; then\n\
                       case \" $* \" in *\" -XX:ErrorFile=\"*) ;; *) exit 99;; esac\n\
                       case \" $* \" in *\" -XX:-CreateCoredumpOnCrash \"*) ;; *) exit 99;; esac\n\
                       echo 'Picked up JAVA_TOOL_OPTIONS: -Dnote=\"version \"21\"\"' >&2\n\
                       echo 'openjdk version \"{release}\"' >&2; exit {status}\n\
                     fi\n\
                     IFS= read -r request\n\
                     echo 'Freerouting failed during startup' >&2; exit 1\n"
                ),
            );
        };
        write_java(25, 0);
        let _ = route(&temp.path().join("crash.ses")).await;
        write_java(21, 1);
        let _ = route(&temp.path().join("crash.ses")).await;
        let counts = || {
            reporter
                .list_pending()
                .iter()
                .map(|report| report.count)
                .collect::<Vec<_>>()
        };
        let before = counts();
        write_executable_script(&java, "#!/nonexistent-copperpour-test-interpreter\n");
        let _ = route(&ses).await;
        write_java(21, 0);
        let _ = route(&ses).await;
        let after_refusals = counts();
        write_executable_script(&java, "#!/dev/null\n");
        let _ = route(&temp.path().join("denied.ses")).await;
        (
            (before, after_refusals),
            counts().iter().sum::<u32>(),
            sent.load(std::sync::atomic::Ordering::Relaxed),
        )
    });
    match previous {
        // SAFETY: serialized by `JAVA_ENV_LOCK` for the duration of this test.
        Some(value) => unsafe { std::env::set_var("JAVA_HOME", value) },
        // SAFETY: serialized by `JAVA_ENV_LOCK` for the duration of this test.
        None => unsafe { std::env::remove_var("JAVA_HOME") },
    }
    assert_eq!(counts, (vec![2], vec![2]));
    assert_eq!(total_captured, 3);
    assert_eq!(sent, 0);
}

/// A repeated upload failure joins its pending report although the transport
/// or EasyEDA text differs; a different failure keeps its own report. Kept in
/// `copperpour-core` because the pending-report store lives here.
#[cfg(all(feature = "jlcpcb", feature = "issue-reporting"))]
#[tokio::test]
async fn a_repeated_upload_failure_joins_its_report_whatever_its_text() {
    use copperpour_tools_fab::order_test_support::{
        ORDER_BOARD, ORDER_ENDPOINT, board_files_cli, endpoint_responding,
    };
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("order.kicad_pcb");
    std::fs::write(&board, ORDER_BOARD).unwrap();
    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
        kicad_cli: board_files_cli(dir.path(), true).display().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let (_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
    let answer = |status: &str, length: usize, body: &str| {
        Some(format!(
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        ))
    };
    let (handler, board) = (&handler, &board);
    let order = |response| async move {
        let (base, _, _) = endpoint_responding(response).await;
        let response = ORDER_ENDPOINT
            .scope(
                base,
                handler.handle_message(serde_json::json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {
                        "name": "generate_jlcpcb_order_link",
                        "arguments": { "board": board, "include_assembly": false, "skip_drc": true }
                    }
                })),
            )
            .await
            .unwrap();
        let result = response.result.unwrap();
        let failure: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            failure["error"]["kind"], "mutation_outcome_uncertain",
            "{failure}"
        );
        failure
    };
    let pairs = [
        // The response is lost: closed before it, or bytes no HTTP
        // client accepts.
        (None, Some("garbled\r\n\r\n".to_owned()), "uncertain"),
        (
            answer("500 Internal Server Error", 1, "a"),
            answer("503 Service Unavailable", 1, "b"),
            "sent",
        ),
        (
            answer("200 OK", 100, "{"),
            answer("500 Internal Server Error", 100, "{"),
            "sent",
        ),
        (answer("200 OK", 1, "a"), answer("200 OK", 2, "{}"), "sent"),
    ];
    for (first, second, outcome) in pairs {
        let first = order(first).await;
        let second = order(second).await;
        assert_ne!(first["reason"], second["reason"]);
        for failure in [first, second] {
            assert_eq!(failure["upload_outcome"], outcome, "{failure}");
        }
        let reports = reporter.list_pending();
        assert!(
            reports.iter().all(|report| report.count == 2),
            "{reports:#?}"
        );
    }
    // A rejected request is neither the server failing nor a redirect.
    order(answer("400 Bad Request", 1, "a")).await;
    assert_eq!(reporter.list_pending().len(), 5);
    order(answer("302 Found", 1, "a")).await;
    assert_eq!(reporter.list_pending().len(), 6);
}
