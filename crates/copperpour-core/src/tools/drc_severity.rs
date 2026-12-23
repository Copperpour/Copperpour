//! DRC severity integration with project creation and the full catalogue.
#[cfg(test)]
mod tests {
    use crate::mcp::handler::McpHandler;
    use crate::tools::ToolContext;
    use crate::tools::{ServerConfig, write_hook};
    use copperpour_tools_pcb::tools::drc_severity::{DRC_CHECKS, handle_set_drc_severity};
    use serde_json::json;
    use std::path::{Path, PathBuf};

    /// pcbnew 10.0.6's own save of a project, its `board.design_settings`
    /// whole (`netclass_diff_pair_kicad10.README.md`).
    const KICAD_PROJECT: &str =
        include_str!("../../tests/fixtures/netclass_diff_pair_kicad10.kicad_pro");

    /// A board whose J1 pads sit closer to the outline than the copper edge
    /// clearance, which KiCad reports as `copper_edge_clearance` at its
    /// default `error` (`drc_ownership_j1.README.md`).
    const BOARD: &str = include_str!("../../tests/fixtures/drc_ownership_j1.kicad_pcb");

    async fn call_with(
        kicad_cli: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            kicad_cli: kicad_cli.to_string(),
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let text = response["content"][0]["text"].as_str().unwrap();
        let mut body: serde_json::Value =
            serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }));
        body["is_error"] = response["isError"].clone();
        body
    }

    async fn call(arguments: serde_json::Value) -> serde_json::Value {
        call_with("kicad-cli", "set_drc_severity", arguments).await
    }

    /// The fixture board as `j1.kicad_pcb`, beside pcbnew's own project file,
    /// or, with `kicad` false, beside the one `create_project` writes, whose
    /// `board.design_settings` is empty.
    async fn project(kicad: bool) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let pro = dir.path().join("j1.kicad_pro");
        if kicad {
            std::fs::write(&pro, KICAD_PROJECT).unwrap();
        } else {
            let body = call_with(
                "kicad-cli",
                "create_project",
                json!({ "path": dir.path(), "name": "j1" }),
            )
            .await;
            assert_ne!(body["is_error"], true, "{body}");
            assert_eq!(read_json(&pro)["board"]["design_settings"], json!({}));
        }
        std::fs::write(dir.path().join("j1.kicad_pcb"), BOARD).unwrap();
        (dir, pro)
    }

    fn read_json(path: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn the_checks_are_the_keys_pcbnew_writes() {
        let project: serde_json::Value = serde_json::from_str(KICAD_PROJECT).unwrap();
        let written: Vec<&str> = project["board"]["design_settings"]["rule_severities"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(written, DRC_CHECKS);
    }

    #[tokio::test]
    async fn only_the_named_check_changes_in_kicads_own_file() {
        let (_dir, pro) = project(true).await;
        let body =
            call(json!({ "project": pro, "severities": { "silk_edge_clearance": "error" } })).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["changed"], true, "{body}");
        assert_eq!(
            body["severities"],
            json!({ "silk_edge_clearance": { "previous": "warning", "current": "error" } })
        );
        let written = std::fs::read_to_string(&pro).unwrap();
        let changed: Vec<(&str, &str)> = KICAD_PROJECT
            .lines()
            .zip(written.lines())
            .filter(|(before, after)| before != after)
            .collect();
        assert_eq!(KICAD_PROJECT.lines().count(), written.lines().count());
        assert_eq!(
            changed,
            [(
                "        \"silk_edge_clearance\": \"warning\",",
                "        \"silk_edge_clearance\": \"error\","
            )]
        );
    }

    #[tokio::test]
    async fn a_project_without_severities_gets_only_the_named_checks() {
        let (_dir, pro) = project(false).await;
        let before = read_json(&pro);
        let body = call(json!({
            "project": pro,
            "severities": { "silk_edge_clearance": "error", "silk_overlap": "ignore" }
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["severities"],
            json!({
                "silk_edge_clearance": { "previous": null, "current": "error" },
                "silk_overlap": { "previous": null, "current": "ignore" }
            })
        );
        let mut after = read_json(&pro);
        assert_eq!(
            after["board"]["design_settings"],
            json!({ "rule_severities": { "silk_edge_clearance": "error", "silk_overlap": "ignore" } })
        );
        after["board"]["design_settings"] = json!({});
        assert_eq!(after, before);
    }

    /// No `board` section at all: each level is made, and nothing else moves.
    #[tokio::test]
    async fn a_project_without_a_board_section_gets_one() {
        let (_dir, pro) = project(false).await;
        let mut before = read_json(&pro);
        before.as_object_mut().unwrap().remove("board");
        std::fs::write(&pro, serde_json::to_string_pretty(&before).unwrap()).unwrap();
        let body = call(json!({ "project": pro, "severities": { "silk_overlap": "error" } })).await;
        assert_ne!(body["is_error"], true, "{body}");
        let mut after = read_json(&pro);
        assert_eq!(
            after.as_object_mut().unwrap().remove("board"),
            Some(json!({ "design_settings": { "rule_severities": { "silk_overlap": "error" } } }))
        );
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn naming_the_severity_the_file_holds_writes_nothing() {
        let (dir, pro) = project(true).await;
        // A write would replace the file with this; none must come.
        write_hook::set("{}\n".to_string());
        let body =
            call(json!({ "project": pro, "severities": { "silk_edge_clearance": "warning" } }))
                .await;
        let armed = write_hook::armed();
        if armed {
            write_hook::run(&dir.path().join("unwritten"));
        }
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["changed"], false, "{body}");
        assert!(armed, "the project file was written");
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), KICAD_PROJECT);
    }

    #[tokio::test]
    async fn a_project_saved_since_the_read_is_left_as_saved() {
        let (_dir, pro) = project(true).await;
        let saved = KICAD_PROJECT.replace(
            "\"silk_overlap\": \"warning\"",
            "\"silk_overlap\": \"error\"",
        );
        assert_ne!(saved, KICAD_PROJECT);
        write_hook::set(saved.clone());
        let body =
            call(json!({ "project": pro, "severities": { "silk_edge_clearance": "error" } })).await;
        assert_eq!(body["is_error"], true, "{body}");
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), saved);
    }

    /// KiCad's internal checks have no severity a user can set,
    /// `hole_near_hole` is KiCad 8's name for `hole_to_hole`, and an ERC check
    /// is not a DRC one.
    #[tokio::test]
    async fn a_check_kicad_does_not_have_is_refused_naming_those_it_has() {
        let (_dir, pro) = project(true).await;
        for check in [
            "silk_edge_clearances",
            "Silk_Edge_Clearance",
            "generic_error",
            "padstack_invalid",
            "hole_near_hole",
            "single_global_label",
        ] {
            let body = call(json!({ "project": pro, "severities": { check: "error" } })).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{check}: {body}");
            let message = body["message"].as_str().unwrap();
            for known in DRC_CHECKS {
                assert!(message.contains(&format!(" {known}")), "{known}: {body}");
            }
        }
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), KICAD_PROJECT);
    }

    /// A later KiCad writes the checks it adds, so a check the file already
    /// names is known even where KiCad 10.0.6 has no such check.
    #[tokio::test]
    async fn a_check_the_file_already_names_is_known() {
        let (_dir, pro) = project(true).await;
        let body =
            call(json!({ "project": pro, "severities": { "silk_over_pad": "error" } })).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        let later = KICAD_PROJECT.replace(
            "\"silk_overlap\": \"warning\",",
            "\"silk_overlap\": \"warning\",\n        \"silk_over_pad\": \"warning\",",
        );
        assert_ne!(later, KICAD_PROJECT);
        std::fs::write(&pro, &later).unwrap();
        let body =
            call(json!({ "project": pro, "severities": { "silk_over_pad": "error" } })).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["severities"]["silk_over_pad"],
            json!({ "previous": "warning", "current": "error" })
        );
    }

    /// KiCad 11.0.0-rc1's own save of a project
    /// (`silk_line_width_kicad11.README.md`).
    const KICAD_11_PROJECT: &str =
        include_str!("../../tests/fixtures/silk_line_width_kicad11.kicad_pro");

    /// Either name of the renamed check is written under the one the file's
    /// KiCad reads, and nothing else changes (#1553).
    #[tokio::test]
    async fn the_text_thickness_check_is_written_under_the_files_own_name() {
        for (text, key, previous) in [
            (KICAD_PROJECT, "text_thickness", "warning"),
            (KICAD_11_PROJECT, "line_width", "error"),
        ] {
            for name in ["text_thickness", "line_width"] {
                let (_dir, pro) = project(true).await;
                std::fs::write(&pro, text).unwrap();
                let mut expected = read_json(&pro);
                let body = call(json!({ "project": pro, "severities": { name: "ignore" } })).await;
                assert_ne!(body["is_error"], true, "{body}");
                let mut reply = json!({ "previous": previous, "current": "ignore" });
                if name != key {
                    reply["key"] = json!(key);
                }
                assert_eq!(body["severities"], json!({ name: reply }));
                expected["board"]["design_settings"]["rule_severities"][key] = json!("ignore");
                assert_eq!(read_json(&pro), expected, "{name} in a file with {key}");
            }
        }
    }

    /// KiCad 11 migrates the old name only in a section with a version (#1553).
    #[tokio::test]
    async fn the_old_name_in_an_empty_section_gets_kicad_10s_version() {
        let (_dir, pro) = project(false).await;
        let mut settings = read_json(&pro);
        let severities = json!({ "text_thickness": "error" });
        let versioned = json!({ "meta": { "version": 2 }, "rule_severities": severities });
        for (before, changed) in [
            (json!({}), true),
            // The severity is already there, and KiCad 11 does not read it.
            (json!({ "rule_severities": severities }), true),
            (versioned.clone(), false),
        ] {
            settings["board"]["design_settings"] = before;
            std::fs::write(&pro, settings.to_string()).unwrap();
            let body =
                call(json!({ "project": pro, "severities": { "line_width": "error" } })).await;
            assert_eq!(body["changed"], changed, "{body}");
            assert_eq!(read_json(&pro)["board"]["design_settings"], versioned);
        }
    }

    /// A KiCad 11 file has the check even where it names no severity for it.
    #[tokio::test]
    async fn the_new_name_is_known_in_a_kicad_11_file_that_does_not_list_it() {
        for name in ["text_thickness", "line_width"] {
            let (_dir, pro) = project(false).await;
            let mut settings = read_json(&pro);
            settings["board"]["design_settings"] = json!({ "meta": { "version": 4 } });
            std::fs::write(&pro, settings.to_string()).unwrap();
            let body = call(json!({ "project": pro, "severities": { name: "error" } })).await;
            assert_eq!(body["changed"], true, "{body}");
            assert_eq!(
                read_json(&pro)["board"]["design_settings"],
                json!({ "meta": { "version": 4 }, "rule_severities": { "line_width": "error" } })
            );
        }
    }

    #[tokio::test]
    async fn both_names_of_one_check_are_refused() {
        let (_dir, pro) = project(true).await;
        let body = call(json!({
            "project": pro,
            "severities": { "text_thickness": "ignore", "line_width": "error" }
        }))
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "severities", "{body}");
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), KICAD_PROJECT);
    }

    #[tokio::test]
    async fn a_project_file_of_another_shape_is_refused_and_left_alone() {
        let (_dir, pro) = project(true).await;
        for text in [
            "not json",
            "[]",
            "{\"board\": 1}",
            "{\"board\": {\"design_settings\": []}}",
            "{\"board\": {\"design_settings\": {\"rule_severities\": []}}}",
        ] {
            std::fs::write(&pro, text).unwrap();
            let body =
                call(json!({ "project": pro, "severities": { "silk_edge_clearance": "error" } }))
                    .await;
            assert_eq!(body["is_error"], true, "{text}: {body}");
            assert_eq!(std::fs::read_to_string(&pro).unwrap(), text);
        }
    }

    /// The schema refuses these before the handler runs; a direct call is
    /// refused by the handler alone.
    #[tokio::test]
    async fn the_handler_refuses_what_the_schema_refuses() {
        let (_dir, pro) = project(true).await;
        let ctx = ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::new()),
        );
        for severities in [
            json!("error"),
            json!({}),
            json!({ "silk_edge_clearance": "Error" }),
            json!({ "silk_edge_clearance": 2 }),
        ] {
            let result =
                handle_set_drc_severity(&json!({ "project": pro, "severities": severities }), &ctx)
                    .await
                    .unwrap();
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("expected text");
            };
            let body: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{severities}: {body}"
            );
        }
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), KICAD_PROJECT);
    }

    /// Through the served call these are the schema's refusals, in its own
    /// words; the handler's all begin "must".
    #[tokio::test]
    async fn a_severity_kicad_would_read_as_error_is_refused() {
        let (_dir, pro) = project(true).await;
        for severity in [
            json!("Error"),
            json!("info"),
            json!("exclusion"),
            json!(""),
            json!(2),
        ] {
            let body = call(json!({
                "project": pro,
                "severities": { "silk_edge_clearance": severity }
            }))
            .await;
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{severity}: {body}"
            );
            assert_eq!(
                body["error"]["field"], "severities.silk_edge_clearance",
                "{body}"
            );
            let reason = body["error"]["reason"].as_str().unwrap();
            assert!(
                !reason.starts_with("must"),
                "the handler refused it: {body}"
            );
        }
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), KICAD_PROJECT);
    }

    #[tokio::test]
    async fn no_check_named_is_refused() {
        let (_dir, pro) = project(false).await;
        let before = std::fs::read_to_string(&pro).unwrap();
        let body = call(json!({ "project": pro, "severities": {} })).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            !reason.starts_with("must"),
            "the handler refused it: {body}"
        );
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), before);
    }

    #[tokio::test]
    async fn a_path_that_is_not_a_project_file_is_refused() {
        let (dir, _pro) = project(true).await;
        let board = dir.path().join("j1.kicad_pcb");
        let body =
            call(json!({ "project": board, "severities": { "silk_edge_clearance": "error" } }))
                .await;
        // A path present but unusable is not an argument error (DEV.md).
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
        // A project under another name: only the extension check stops the
        // write, since no project lock is looked for beside it.
        let copy = dir.path().join("j1.json");
        std::fs::write(&copy, KICAD_PROJECT).unwrap();
        let body =
            call(json!({ "project": copy, "severities": { "silk_edge_clearance": "error" } }))
                .await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), KICAD_PROJECT);
    }

    #[tokio::test]
    async fn a_project_kicad_holds_is_refused_even_where_nothing_would_change() {
        let (dir, pro) = project(true).await;
        std::fs::write(dir.path().join("~j1.kicad_pro.lck"), "").unwrap();
        for severity in ["error", "warning"] {
            let body = call(json!({
                "project": pro,
                "severities": { "silk_edge_clearance": severity }
            }))
            .await;
            assert_eq!(
                body["error"]["kind"], "unsafe_file_fallback",
                "{severity}: {body}"
            );
        }
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), KICAD_PROJECT);
    }

    #[tokio::test]
    async fn a_missing_project_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let pro = dir.path().join("j1.kicad_pro");
        let body =
            call(json!({ "project": pro, "severities": { "silk_edge_clearance": "error" } })).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert!(!pro.exists());
    }

    /// KiCad's DRC decides: kicad-cli reports the board's
    /// `copper_edge_clearance` violations at the severity set, and none once
    /// it is `ignore`, from pcbnew's own project file and from one with empty
    /// design settings.
    ///
    ///     KICAD_CLI=/path/to/kicad-cli cargo test -p copperpour-core --lib \
    ///         drc_severity::tests::live -- --ignored
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_run_drc_reports_copper_edge_clearance_as_set() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        for kicad in [true, false] {
            let (dir, pro) = project(kicad).await;
            let board = dir.path().join("j1.kicad_pcb");
            let edge = |severity: &str| {
                let (cli, board, severity) = (cli.clone(), board.clone(), severity.to_string());
                async move {
                    let body =
                        call_with(&cli, "run_drc", json!({ "board": board, "limit": 500 })).await;
                    assert_ne!(body["is_error"], true, "{body}");
                    let found: Vec<_> = body["violations"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|violation| violation["rule"] == "copper_edge_clearance")
                        .collect();
                    // KiCad's report names the check exactly while it is off.
                    let ignored = body["ignored_checks"]
                        .as_array()
                        .expect("KiCad 10 lists the ignored checks")
                        .contains(&json!("copper_edge_clearance"));
                    assert_eq!(ignored, severity == "ignore", "{body}");
                    match severity.as_str() {
                        "ignore" => assert!(found.is_empty(), "{body}"),
                        _ => {
                            assert!(!found.is_empty(), "{body}");
                            for violation in found {
                                assert_eq!(violation["severity"], severity, "{body}");
                            }
                        }
                    }
                }
            };
            // KiCad's default, and pcbnew's file, report it as an error.
            edge("error").await;
            for severity in ["warning", "ignore", "error"] {
                let body = call(json!({
                    "project": pro,
                    "severities": { "copper_edge_clearance": severity }
                }))
                .await;
                assert_ne!(body["is_error"], true, "{body}");
                edge(severity).await;
            }
        }
    }
}
