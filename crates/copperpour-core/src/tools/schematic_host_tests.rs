//! Full-catalogue tests that need the core host, its features or IPC discovery.
use super::sch_export::tools;
use serde_json::json;
#[cfg(feature = "jlcpcb")]
use {
    super::{
        ServerConfig, ToolContext, ToolRouter, sch_batch::handle_batch_place_components,
        sch_components::handle_add_schematic_component,
    },
    copperpour_schematic_editor as cse,
    std::sync::Arc,
};
/// A context whose `jlcpcb_db_path` setting names `db_path`, as a caller
/// configures the catalog: the placement tools take no path argument.
#[cfg(feature = "jlcpcb")]
fn ctx_with_catalog(db_path: &std::path::Path) -> ToolContext {
    ToolContext::new(
        ServerConfig {
            jlcpcb_db_path: Some(db_path.to_path_buf()),
            ..Default::default()
        },
        Arc::new(ToolRouter::new()),
    )
}

/// `lcsc_id` fills fields from the catalog, so a build without it doesn't
/// offer the argument, in either placement tool (#210).
#[test]
fn placement_offers_lcsc_id_only_with_the_catalog() {
    for (toolset, name) in [
        ("sch_components", "add_schematic_component"),
        ("sch_batch", "batch_place_components"),
    ] {
        let tool = crate::router::registry::tools_for(toolset)
            .unwrap()
            .into_iter()
            .find(|tool| tool.name == name)
            .unwrap();
        let schema = tool.input_schema.to_string();
        assert_eq!(
            schema.contains("\"lcsc_id\""),
            cfg!(feature = "jlcpcb"),
            "{name}"
        );
        assert!(schema.contains("\"fields\""), "{name}");
    }
}

#[tokio::test]
#[cfg(feature = "jlcpcb")]
async fn placement_enriches_from_jlcpcb_db_using_lcsc_id() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("jlcpcb.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
            "CREATE TABLE components (LCSC TEXT, MFR_Part TEXT, Package TEXT, Manufacturer TEXT, Library_Type TEXT, Description TEXT, Datasheet TEXT, Price REAL, Stock INTEGER, Category TEXT)",
            [],
        ).unwrap();
    conn.execute(
            "INSERT INTO components VALUES ('C2856837', 'FPC-05FB-40PH20', '0.5mm', 'XUNPU', 'Extended', '0.5mm Pitch 40 Pin FPC Connector', 'https://example.com/fpc.pdf', 0.5, 100, 'Connectors')",
            [],
        ).unwrap();

    let path = dir.path().join("enrich.kicad_sch");
    std::fs::write(
            &path,
            "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"Device:CONN\"\n      (property \"Reference\" \"J\" (at 0 0 0))\n      (property \"Value\" \"CONN\" (at 0 0 0))\n      (property \"Datasheet\" \"~\" (at 0 0 0))\n      (property \"Description\" \"\" (at 0 0 0))\n    )\n  )\n)\n",
        )
        .unwrap();

    let result = handle_add_schematic_component(
        &json!({
            "schematic": path.display().to_string(),
            "lib_id": "Device:CONN",
            "reference": "J1",
            "x": 100.0,
            "y": 50.0,
            "lcsc_id": "C2856837",
        }),
        &ctx_with_catalog(&db_path),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let sch = cse::Schematic::load(&path).unwrap();
    let field = |name: &str| {
        sch.symbols
            .iter()
            .find(|s| s.reference() == Some("J1"))
            .and_then(|s| s.properties.iter().find(|p| p.name == name))
            .map(|p| p.value.as_str())
    };
    assert_eq!(field("LCSC"), Some("C2856837"));
    assert_eq!(field("MPN"), Some("FPC-05FB-40PH20"));
    assert_eq!(field("Manufacturer"), Some("XUNPU"));
    assert_eq!(field("Datasheet"), Some("https://example.com/fpc.pdf"));

    // The response says the catalog was read and had the part (#209).
    let body: serde_json::Value = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap()
        }
        other => panic!("expected text content, got {other:?}"),
    };
    assert_eq!(body["lcsc_catalog"]["read"], true, "{body}");
    assert_eq!(body["lcsc_catalog"]["part_found"], true, "{body}");
    assert_eq!(body["lcsc_catalog"]["path"], json!(db_path), "{body}");
    assert_eq!(
        field("Description"),
        Some("0.5mm Pitch 40 Pin FPC Connector")
    );
}

/// A catalog that can't be read doesn't stop the placement, and the
/// response says why the fields weren't filled, as every catalog tool
/// reports it (#209). Before, the lookup failed silently.
#[tokio::test]
#[cfg(feature = "jlcpcb")]
async fn placement_reports_an_unreadable_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("jlcpcb.db");
    std::fs::write(&db_path, "not a database").unwrap();
    let path = dir.path().join("unreadable.kicad_sch");
    std::fs::write(
            &path,
            "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"Device:CONN\"\n      (property \"Reference\" \"J\" (at 0 0 0))\n      (property \"Value\" \"CONN\" (at 0 0 0))\n    )\n  )\n)\n",
        )
        .unwrap();

    let result = handle_add_schematic_component(
        &json!({
            "schematic": path.display().to_string(),
            "lib_id": "Device:CONN",
            "reference": "J1",
            "x": 100.0,
            "y": 50.0,
            "lcsc_id": "C2856837",
        }),
        &ctx_with_catalog(&db_path),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");
    let body: serde_json::Value = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap()
        }
        other => panic!("expected text content, got {other:?}"),
    };
    let report = &body["lcsc_catalog"];
    assert_eq!(report["read"], false, "{body}");
    assert!(report.get("part_found").is_none(), "{body}");
    assert!(
        report["reason"]
            .as_str()
            .unwrap()
            .starts_with("cannot read the catalog at "),
        "{body}"
    );
    let sch = cse::Schematic::load(&path).unwrap();
    let lcsc = sch
        .symbols
        .iter()
        .find(|s| s.reference() == Some("J1"))
        .and_then(|s| s.properties.iter().find(|p| p.name == "LCSC"))
        .map(|p| p.value.clone());
    assert_eq!(lcsc.as_deref(), Some("C2856837"));
}

/// Each placed entry with an LCSC number carries the catalog's report;
/// one without has none (#209).
#[tokio::test]
#[cfg(feature = "jlcpcb")]
async fn batch_place_components_reports_the_catalog_per_entry() {
    let (dir, path) = copperpour_tools_schematic::tools::batch_fixture::seeded_schematic();
    let db_path = dir.path().join("jlcpcb.db");
    std::fs::write(&db_path, "not a database").unwrap();
    let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1", "lcsc_id": "C12345" },
                    { "lib_id": "Device:R", "x": 110.0, "y": 100.0, "reference": "R2" }
                ]
            }),
            &ctx_with_catalog(&db_path),
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{result:?}");
    let body: serde_json::Value = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap()
        }
        other => panic!("expected text content, got {other:?}"),
    };
    let placed = body["placed"].as_array().expect("placed");
    assert_eq!(placed.len(), 2, "{body}");
    assert_eq!(placed[0]["lcsc_catalog"]["read"], false, "{body}");
    assert!(
        placed[0]["lcsc_catalog"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("cannot read the catalog at ")
    );
    assert!(placed[1].get("lcsc_catalog").is_none(), "{body}");
}

#[test]
fn render_and_baseline_tools_are_registered() {
    let names: Vec<&str> = tools().iter().map(|t| t.name).collect();
    assert!(names.contains(&"render_schematic_png"), "{names:?}");
    assert!(names.contains(&"set_visual_baseline"), "{names:?}");
    assert!(names.contains(&"compare_visual_baseline"), "{names:?}");
    assert_eq!(names.len(), 11, "sch_export tool count");
}

use super::project_file_writer_tests::{served_call, text_of};
#[tokio::test]
async fn move_labels_by_offset_accepts_both_spellings_of_an_escaped_name() {
    const LABEL_MOVE: &str = include_str!("../../tests/fixtures/label_move_kicad10.kicad_sch");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("label.kicad_sch");
    std::fs::write(&path, LABEL_MOVE).unwrap();
    let handler = crate::mcp::handler::McpHandler::new(super::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let renamed = served_call(
        &handler,
        "rename_schematic_net_label",
        json!({ "schematic": path, "net": "(at 1 2)", "new_name": "I2C/BUS", "scope": "sheet" }),
    )
    .await;
    assert!(!renamed.is_error, "{}", text_of(&renamed));
    let renamed = std::fs::read_to_string(&path).unwrap();

    // Move lookup keeps the line breaks that the rename strips.
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
    let refused = served_call(
        &handler,
        "move_labels_by_offset",
        json!({ "schematic": path, "net": "I2C/\nBUS", "dx": 2.54, "dy": 0 }),
    )
    .await;
    assert!(refused.is_error);
    let body: serde_json::Value = serde_json::from_str(text_of(&refused)).unwrap();
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(
        body["error"]["reason"],
        "No label named 'I2C/\nBUS' in this schematic"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), renamed);
    #[cfg(feature = "issue-reporting")]
    assert!(reporter.list_pending().is_empty());

    let moved = served_call(
        &handler,
        "move_labels_by_offset",
        json!({ "schematic": path, "net": "I2C/BUS", "dx": 2.54, "dy": 0 }),
    )
    .await;
    assert!(!moved.is_error, "{}", text_of(&moved));
    let body: serde_json::Value = serde_json::from_str(text_of(&moved)).unwrap();
    assert_eq!(body["moved_labels"], 1);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        LABEL_MOVE.replace(
            "(label \"(at 1 2)\"\n\t\t(at 114.3 97.79 0)",
            "(label \"I2C{slash}BUS\"\n\t\t(at 116.84 97.79 0)",
        ),
    );

    // add_schematic_net_label saves a raw slash.
    let added = served_call(
        &handler,
        "add_schematic_net_label",
        json!({ "schematic": path, "net": "I2C/BUS", "x": 127.0, "y": 97.79 }),
    )
    .await;
    assert!(!added.is_error, "{}", text_of(&added));
    let added = std::fs::read_to_string(&path).unwrap();

    for (net, escaped_x, raw_x) in [
        ("I2C{slash}BUS", "119.38", "129.54"),
        ("I2C/BUS", "121.92", "132.08"),
    ] {
        let moved = served_call(
            &handler,
            "move_labels_by_offset",
            json!({ "schematic": path, "net": net, "dx": 2.54, "dy": 0 }),
        )
        .await;
        assert!(!moved.is_error, "{net}: {}", text_of(&moved));
        let body: serde_json::Value = serde_json::from_str(text_of(&moved)).unwrap();
        assert_eq!(body["moved_labels"], 2);
        let expected = added
            .replace(
                "(label \"I2C{slash}BUS\"\n\t\t(at 116.84 97.79 0)",
                &format!("(label \"I2C{{slash}}BUS\"\n\t\t(at {escaped_x} 97.79 0)"),
            )
            .replace(
                "(label \"I2C/BUS\"\n\t\t(at 127 97.79 0)",
                &format!("(label \"I2C/BUS\"\n\t\t(at {raw_x} 97.79 0)"),
            );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }
}

#[cfg(unix)]
mod transfer {
    use super::*;
    use copperpour_tools_schematic::tools::sch_transfer::test_support::{host_fixture, snapshot};
    #[cfg(feature = "issue-reporting")]
    const OPERATION: &str = "move_schematic_objects_between_sheets";
    /// The closed-board check's malformed-reply failure is served as the
    /// reportable error it is, not folded into a plan refusal.
    #[cfg(all(unix, feature = "issue-reporting"))]
    #[tokio::test]
    async fn transfer_reports_a_malformed_sibling_reply_and_writes_nothing() {
        use crate::tools::multi_endpoint_discovery_tests::{SiblingRig, call_served};
        let (dir, board, args, _) = host_fixture(None);
        std::fs::write(
            &board,
            include_str!("../../tests/fixtures/drc_ownership_j1.kicad_pcb"),
        )
        .unwrap();
        let kicad = tempfile::tempdir().unwrap();
        let mut rig = SiblingRig::new(kicad.path(), &board).await;
        rig.answer_board_query(SiblingRig::GARBLED.to_vec());
        let before = snapshot(dir.path());

        let (is_error, body) = call_served(&rig.handler, 1, OPERATION, args).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("No edits were sent"),
            "{body}"
        );
        assert_eq!(body["outcome"]["status"], "failed", "{body}");
        let pending = rig.reporter.list_pending();
        assert_eq!(pending.len(), 1, "{body}");
        assert_eq!(pending[0].payload.tool.as_deref(), Some(OPERATION));
        rig.assert_no_edit_or_send();
        assert_eq!(snapshot(dir.path()), before);
    }

    #[tokio::test]
    async fn transfer_refuses_when_a_stale_selection_hides_another_editor() {
        use serde_json::Value;
        let control = tempfile::tempdir().unwrap();
        let (dir, board, args, script) = host_fixture(Some(&control));
        let script = script.unwrap();
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            kicad_cli: script.to_str().unwrap().into(),
            ipc_address: String::new(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let call = |dry_run: bool, revision: Option<&str>| {
            let mut arguments = args.clone();
            arguments["dry_run"] = json!(dry_run);
            if let Some(revision) = revision {
                arguments["expected_plan_revision"] = json!(revision);
            }
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"move_schematic_objects_between_sheets", "arguments":arguments
            }})
        };
        let kind = |response: &Value| -> Value {
            let body: Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            body["error"]["kind"].clone()
        };
        let before = snapshot(dir.path());
        let planned = handler
            .handle_message(call(true, None))
            .await
            .unwrap()
            .result
            .unwrap();
        let planned: Value =
            serde_json::from_str(planned["content"][0]["text"].as_str().unwrap()).unwrap();
        let revision = planned["plan_revision"].as_str().unwrap().to_owned();
        assert!(!planned["pcb_path_mapping"].as_object().unwrap().is_empty());
        assert_eq!(snapshot(dir.path()), before);
        for holds_board in [false, true] {
            for dry_run in [true, false] {
                // Use fresh discovery state: a dry-run refusal must not
                // prime the route or observation used by the apply case.
                let sockets = tempfile::tempdir().unwrap();
                let (handler, _sibling) =
                    super::super::multi_endpoint_discovery_tests::transfer_with_stale_selection(
                        sockets.path(),
                        &board,
                        holds_board,
                        script.to_str().unwrap().into(),
                    )
                    .await;
                let response = handler
                    .handle_message(call(dry_run, (!dry_run).then_some(revision.as_str())))
                    .await
                    .unwrap()
                    .result
                    .unwrap();
                assert_eq!(snapshot(dir.path()), before, "{response}");
                assert!(
                    copperpour_sexp::inspect_file_transactions(dir.path())
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(kind(&response), "plan_blocked", "{response}");
                assert!(
                    response
                        .to_string()
                        .contains("Cannot prove that the project PCB is closed"),
                    "{response}"
                );
            }
        }
    }
}

mod project_variables {
    use copperpour_tools_schematic::tools::layout_fixture::*;
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    #[tokio::test]
    async fn overrides_require_the_same_proven_variable_context() {
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_shared();
        let current = snapshot("candidate");
        let other = snapshot("baseline");
        let backup = sibling(&current, &other);
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/layout_project_variables_kicad10");
        let copy_project = |variant: &str, destination: PathBuf| {
            fs::copy(fixtures.join(variant).join("sparse.kicad_pro"), destination).unwrap();
        };
        // The sidecar lists a separate root and owns neither compared sheet.
        let project = other.path.with_extension("kicad_pro");
        copy_project("override-b", project.clone());
        let args = json!({"project": project, "new_name": "unrelated"});
        let (error, result) = rpc(&handler, "rename_project", args).await;
        assert!(!error, "{result}");
        let root = "unrelated.kicad_sch";
        fs::copy(
            other.path.with_file_name(root),
            current.path.with_file_name(root),
        )
        .unwrap();
        fs::copy(
            other.path.with_file_name("unrelated.kicad_pro"),
            backup.with_extension("kicad_pro"),
        )
        .unwrap();

        let owner = current.path.with_extension("kicad_pro");
        assert_unproved_datasheet(&compare_backup(&handler, &current, &backup).await, &current);
        copy_project("override-a", owner.clone());
        assert_unproved_datasheet(&compare_backup(&handler, &current, &backup).await, &current);
        copy_project("override-b", owner);
        let result = compare_backup(&handler, &current, &backup).await;
        assert_verdict(&result, "unchanged");
        assert_eq!(result["reasons"], json!([]));
    }
}
