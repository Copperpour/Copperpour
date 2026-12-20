//! ERC severity integration with project creation and the full catalogue.
#[cfg(test)]
mod tests {
    use crate::tools::ToolContext;
    use copperpour_tools_schematic::tools::erc_severity::{ERC_CHECKS, handle_set_erc_severity};
    use serde_json::json;

    use crate::tools::{ServerConfig, write_hook};
    use std::path::{Path, PathBuf};

    /// eeschema 10.0.6's own save of a project, its `erc` section whole.
    const KICAD_PROJECT: &str =
        include_str!("../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro");

    /// KiCad 10.0.6's save of a sheet whose global label `LONE` appears once
    /// and `PAIR` twice.
    const SHEET: &str = include_str!("../../tests/fixtures/erc_severity_kicad10.kicad_sch");

    async fn call_with(
        kicad_cli: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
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
        call_with("kicad-cli", "set_erc_severity", arguments).await
    }

    /// The fixture sheet as `lone.kicad_sch`, beside eeschema's own project
    /// file, or, with `kicad` false, beside the one `create_project` writes,
    /// which has no `erc` section.
    async fn project(kicad: bool) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let pro = dir.path().join("lone.kicad_pro");
        if kicad {
            std::fs::write(&pro, KICAD_PROJECT).unwrap();
        } else {
            let body = call_with(
                "kicad-cli",
                "create_project",
                json!({ "path": dir.path(), "name": "lone" }),
            )
            .await;
            assert_ne!(body["is_error"], true, "{body}");
            assert!(read_json(&pro).get("erc").is_none());
        }
        std::fs::write(dir.path().join("lone.kicad_sch"), SHEET).unwrap();
        (dir, pro)
    }

    fn read_json(path: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn the_checks_are_the_keys_eeschema_writes() {
        let project: serde_json::Value = serde_json::from_str(KICAD_PROJECT).unwrap();
        let written: Vec<&str> = project["erc"]["rule_severities"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(written, ERC_CHECKS);
    }

    #[tokio::test]
    async fn only_the_named_check_changes_in_kicads_own_file() {
        let (_dir, pro) = project(true).await;
        let body =
            call(json!({ "project": pro, "severities": { "single_global_label": "error" } })).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["changed"], true, "{body}");
        assert_eq!(
            body["severities"],
            json!({ "single_global_label": { "previous": "ignore", "current": "error" } })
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
                "      \"single_global_label\": \"ignore\",",
                "      \"single_global_label\": \"error\","
            )]
        );
    }

    #[tokio::test]
    async fn a_project_without_an_erc_section_gets_only_the_named_checks() {
        let (_dir, pro) = project(false).await;
        let before = read_json(&pro);
        let body = call(json!({
            "project": pro,
            "severities": { "single_global_label": "error", "label_dangling": "ignore" }
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["severities"],
            json!({
                "label_dangling": { "previous": null, "current": "ignore" },
                "single_global_label": { "previous": null, "current": "error" }
            })
        );
        let mut after = read_json(&pro);
        assert_eq!(
            after["erc"],
            json!({ "rule_severities": { "label_dangling": "ignore", "single_global_label": "error" } })
        );
        after.as_object_mut().unwrap().remove("erc");
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn naming_the_severity_the_file_holds_writes_nothing() {
        let (dir, pro) = project(true).await;
        // A write would replace the file with this; none must come.
        write_hook::set("{}\n".to_string());
        let body =
            call(json!({ "project": pro, "severities": { "single_global_label": "ignore" } }))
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
            "\"pin_not_connected\": \"error\"",
            "\"pin_not_connected\": \"warning\"",
        );
        write_hook::set(saved.clone());
        let body =
            call(json!({ "project": pro, "severities": { "single_global_label": "error" } })).await;
        assert_eq!(body["is_error"], true, "{body}");
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), saved);
    }

    #[tokio::test]
    async fn a_check_kicad_does_not_have_is_refused_naming_those_it_has() {
        let (_dir, pro) = project(true).await;
        for check in [
            "single_global_labels",
            "Single_Global_Label",
            "generic-error",
            "duplicate_pins",
        ] {
            let body = call(json!({ "project": pro, "severities": { check: "error" } })).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{check}: {body}");
            let message = body["message"].as_str().unwrap();
            for known in ERC_CHECKS {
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
            call(json!({ "project": pro, "severities": { "same_local_global_power": "error" } }))
                .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        let later = KICAD_PROJECT.replace(
            "\"same_local_global_label\": \"warning\",",
            "\"same_local_global_label\": \"warning\",\n      \"same_local_global_power\": \"warning\",",
        );
        assert_ne!(later, KICAD_PROJECT);
        std::fs::write(&pro, &later).unwrap();
        let body =
            call(json!({ "project": pro, "severities": { "same_local_global_power": "error" } }))
                .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["severities"]["same_local_global_power"],
            json!({ "previous": "warning", "current": "error" })
        );
    }

    #[tokio::test]
    async fn a_project_file_of_another_shape_is_refused_and_left_alone() {
        let (_dir, pro) = project(true).await;
        for text in [
            "not json",
            "[]",
            "{\"erc\": 1}",
            "{\"erc\": {\"rule_severities\": []}}",
        ] {
            std::fs::write(&pro, text).unwrap();
            let body =
                call(json!({ "project": pro, "severities": { "single_global_label": "error" } }))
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
            json!({ "single_global_label": "Error" }),
            json!({ "single_global_label": 2 }),
        ] {
            let result =
                handle_set_erc_severity(&json!({ "project": pro, "severities": severities }), &ctx)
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
                "severities": { "single_global_label": severity }
            }))
            .await;
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{severity}: {body}"
            );
            assert_eq!(
                body["error"]["field"], "severities.single_global_label",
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
        let sheet = dir.path().join("lone.kicad_sch");
        let body =
            call(json!({ "project": sheet, "severities": { "single_global_label": "error" } }))
                .await;
        // A path present but unusable is not an argument error (DEV.md).
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(std::fs::read_to_string(&sheet).unwrap(), SHEET);
        // A project under another name: only the extension check stops the
        // write, since no project lock is looked for beside it.
        let copy = dir.path().join("lone.json");
        std::fs::write(&copy, KICAD_PROJECT).unwrap();
        let body =
            call(json!({ "project": copy, "severities": { "single_global_label": "error" } }))
                .await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), KICAD_PROJECT);
    }

    #[tokio::test]
    async fn a_project_kicad_holds_is_refused_even_where_nothing_would_change() {
        let (dir, pro) = project(true).await;
        std::fs::write(dir.path().join("~lone.kicad_pro.lck"), "").unwrap();
        for severity in ["error", "ignore"] {
            let body = call(json!({
                "project": pro,
                "severities": { "single_global_label": severity }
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
        let pro = dir.path().join("lone.kicad_pro");
        let body =
            call(json!({ "project": pro, "severities": { "single_global_label": "error" } })).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert!(!pro.exists());
    }

    /// KiCad's ERC decides: kicad-cli reports `single_global_label` on `LONE`
    /// alone at the severity set, and not at all once it is `ignore`, from
    /// eeschema's own project file and from one with no `erc` section.
    ///
    ///     KICAD_CLI=/path/to/kicad-cli cargo test -p copperpour-core --lib \
    ///         erc_severity::tests::live -- --ignored
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_run_erc_reports_single_global_label_as_set() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        for kicad in [true, false] {
            let (dir, pro) = project(kicad).await;
            let sheet = dir.path().join("lone.kicad_sch");
            let lone = |severity: &str| {
                let (cli, sheet, severity) = (cli.clone(), sheet.clone(), severity.to_string());
                async move {
                    let body = call_with(
                        &cli,
                        "run_erc",
                        json!({ "schematic": sheet, "severity": "info" }),
                    )
                    .await;
                    assert_ne!(body["is_error"], true, "{body}");
                    let found: Vec<_> = body["violations"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|violation| violation["rule"] == "single_global_label")
                        .collect();
                    match severity.as_str() {
                        "ignore" => assert!(found.is_empty(), "{body}"),
                        _ => {
                            assert_eq!(found.len(), 1, "{body}");
                            assert_eq!(found[0]["severity"], severity, "{body}");
                            assert!(found[0].to_string().contains("LONE"), "{body}");
                        }
                    }
                }
            };
            // KiCad's default, and eeschema's file, leave the check off.
            lone("ignore").await;
            for severity in ["error", "warning", "ignore"] {
                let body = call(json!({
                    "project": pro,
                    "severities": { "single_global_label": severity }
                }))
                .await;
                assert_ne!(body["is_error"], true, "{body}");
                lone(severity).await;
            }
        }
    }
}
