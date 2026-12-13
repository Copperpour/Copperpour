use super::*;
use crate::mcp::{error::extract_error_kind, protocol::ToolContent};
use crate::tools::{ServerConfig, ToolContext};
use std::sync::Arc;

const CONNECTIVITY: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/junction_reconcile.kicad_sch");
const ECC83: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch");

fn context() -> ToolContext {
    ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(crate::router::ToolRouter::empty()),
    )
}

fn fixture(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("batch-delete.kicad_sch");
    std::fs::write(&path, content).unwrap();
    (directory, path)
}

fn body(result: &CallToolResult) -> serde_json::Value {
    assert!(!result.is_error, "{result:?}");
    let ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text result");
    };
    serde_json::from_str(text).unwrap()
}

fn has_junction(content: &str, x: f64, y: f64) -> bool {
    let tree = copperpour_sexp::parse_sexp(content).unwrap();
    copperpour_sexp::schematic::extract_junctions(&tree)
        .iter()
        .any(|&(jx, jy)| copperpour_sexp::geometry::points_coincident(x, y, jx, jy, 0.01))
}

#[test]
fn schematic_skeleton_tags_are_never_uuid_delete_targets() {
    for tag in [
        "version",
        "generator",
        "generator_version",
        "uuid",
        "paper",
        "title_block",
        "lib_symbols",
        "sheet_instances",
        "symbol_instances",
        "embedded_fonts",
    ] {
        assert!(!is_deletable_schematic_tag(tag), "{tag}");
    }
    assert!(is_deletable_schematic_tag("text"));
    assert!(is_deletable_schematic_tag("wire"));
}

#[tokio::test]
async fn both_aliases_dedupe_references_and_report_missing_without_partial_units() {
    for generic in [true, false] {
        let (_directory, path) = fixture(ECC83);
        let args = json!({
            "schematic": path,
            "references": ["U1", "MISSING", "U1"]
        });
        let result = if generic {
            handle_batch_delete(&args, &context()).await.unwrap()
        } else {
            handle_batch_delete_components(&args, &context())
                .await
                .unwrap()
        };
        let response = body(&result);

        assert_eq!(response["deleted_count"], 1);
        assert_eq!(response["deleted"], json!(["U1"]));
        assert_eq!(response["deleted_components"][0]["deleted_units"], 3);
        assert_eq!(response["errors"], json!(["Component 'MISSING' not found"]));
        let after = copperpour_sexp::schematic::read_schematic(&path).unwrap().1;
        let instances = extract_symbol_instances(&after);
        assert!(instances.iter().all(|instance| instance.reference != "U1"));
        assert!(instances.iter().any(|instance| instance.reference == "R1"));
    }
}

#[tokio::test]
async fn overlapping_reference_and_unit_uuid_delete_one_whole_component() {
    let (_directory, path) = fixture(ECC83);
    let tree = copperpour_sexp::schematic::read_schematic(&path).unwrap().1;
    let uuid = extract_symbol_instances(&tree)
        .into_iter()
        .find(|instance| instance.reference == "U1")
        .and_then(|instance| instance.uuid)
        .unwrap();
    let result = handle_batch_delete(
        &json!({
            "schematic": path,
            "references": ["U1"],
            "uuids": [uuid, uuid]
        }),
        &context(),
    )
    .await
    .unwrap();
    let response = body(&result);

    assert_eq!(response["deleted"], json!(["U1"]));
    assert_eq!(response["deleted_components"][0]["deleted_units"], 3);
    assert_eq!(response["deleted_item_uuids"], json!([]));
}

#[tokio::test]
async fn component_batch_reconciles_junctions_and_no_connects_once() {
    for generic in [true, false] {
        let (_directory, path) = fixture(CONNECTIVITY);
        let args = json!({ "schematic": path, "references": ["R1", "R3"] });
        let result = if generic {
            handle_batch_delete(&args, &context()).await.unwrap()
        } else {
            handle_batch_delete_components(&args, &context())
                .await
                .unwrap()
        };
        let response = body(&result);

        assert_eq!(response["deleted_count"], 2);
        assert_eq!(response["removed_no_connects_count"], 1);
        assert_eq!(response["junctions_pruned_count"], 1);
        let committed = std::fs::read_to_string(&path).unwrap();
        assert!(!has_junction(&committed, 120.65, 139.7));
        assert!(has_junction(&committed, 120.65, 170.18));
        assert!(!committed.contains("3f9dbc19-858e-4bf8-b937-b169159de4c8"));
    }
}

#[tokio::test]
async fn total_missing_or_protected_selection_is_structured_stale_and_unchanged() {
    let cases = [
        json!({ "references": ["MISSING"] }),
        json!({ "uuids": ["5a1d3bbf-65fe-4cc0-9d9e-4ec47d238186"] }),
        json!({ "uuids": ["8026d02f-ff62-464a-9ce5-e55f42254b73"] }),
    ];
    for selection in cases {
        let (_directory, path) = fixture(CONNECTIVITY);
        let mut args = selection;
        args["schematic"] = json!(path);
        let result = handle_batch_delete(&args, &context()).await.unwrap();

        assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), CONNECTIVITY);
    }
}

/// #954: a reference passed in `uuids` is not deleted as a component, and
/// its error says where references go. R1 and the wire UUID are as eeschema
/// wrote them in the fixture.
#[tokio::test]
async fn reference_in_uuids_names_the_references_argument() {
    let (_directory, path) = fixture(CONNECTIVITY);
    let result = handle_batch_delete(
        &json!({
            "schematic": path,
            "uuids": ["18704fbf-0b66-4864-a63f-39e3ac9f5a5c", "R1", "MISSING"]
        }),
        &context(),
    )
    .await
    .unwrap();
    let response = body(&result);

    assert_eq!(
        response["deleted_item_uuids"],
        json!(["18704fbf-0b66-4864-a63f-39e3ac9f5a5c"])
    );
    assert_eq!(
        response["errors"],
        json!([
            "UUID 'R1' not found; 'R1' is a component reference, pass it in references",
            "UUID 'MISSING' not found"
        ])
    );
    let after = copperpour_sexp::schematic::read_schematic(&path).unwrap().1;
    assert!(extract_symbol_instances(&after)
        .iter()
        .any(|instance| instance.reference == "R1"));
}

/// #954 through `tools/call`: references alone in `uuids` select nothing,
/// so the refusal carries the hint and the file is unchanged. #PWR01 and
/// U1 (three units) are eeschema's designators in the ECC83 fixture.
/// A reference passed in both arguments is deleted, so the `uuids` miss
/// keeps its plain error instead of advice the caller already followed.
#[tokio::test]
async fn reference_in_both_arguments_gets_no_hint() {
    let (_directory, path) = fixture(CONNECTIVITY);
    let result = handle_batch_delete(
        &json!({ "schematic": path, "references": ["R1"], "uuids": ["R1"] }),
        &context(),
    )
    .await
    .unwrap();
    let response = body(&result);

    assert_eq!(response["deleted"], json!(["R1"]));
    assert_eq!(response["errors"], json!(["UUID 'R1' not found"]));
}

#[tokio::test]
async fn served_reference_only_uuids_refuse_with_the_hint() {
    let (_directory, path) = fixture(ECC83);
    let handler = crate::test_handler(ServerConfig {
        auto_load_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");

    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 954,
            "method": "tools/call",
            "params": {
                "name": "batch_delete",
                "arguments": { "schematic": path, "uuids": ["#PWR01", "U1"] }
            }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    assert_eq!(result["isError"], json!(true), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    let error: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(error["error"]["kind"], "stale_target", "{error}");
    for reference in ["#PWR01", "U1"] {
        assert!(
            text.contains(&format!(
                "'{reference}' is a component reference, pass it in references"
            )),
            "{text}"
        );
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
}

#[test]
fn batch_delete_description_names_both_selection_arguments() {
    let tool = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|tool| tool.name == "batch_delete")
        .unwrap();
    for argument in ["uuids", "references"] {
        assert!(
            tool.description.contains(argument),
            "{argument}: {}",
            tool.description
        );
    }
    let uuids = &tool.input_schema["properties"]["uuids"]["description"];
    assert!(uuids.as_str().unwrap().contains("references"), "{uuids}");
}

#[tokio::test]
async fn duplicate_top_level_uuid_is_ambiguous_and_unchanged() {
    let closing = CONNECTIVITY.rfind("\n)").unwrap();
    let duplicate =
        "\t(junction\n\t\t(at 1 1)\n\t\t(uuid \"6f08a78f-7ec2-45e6-ba39-1d930be32b74\")\n\t)\n";
    let original = format!(
        "{}{}{}",
        &CONNECTIVITY[..closing + 1],
        duplicate,
        &CONNECTIVITY[closing + 1..]
    );
    let (_directory, path) = fixture(&original);
    let result = handle_batch_delete_components(
        &json!({ "schematic": path, "references": ["R1"] }),
        &context(),
    )
    .await
    .unwrap();

    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("ambiguous_target")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn stale_revision_refuses_the_whole_batch_without_overwriting() {
    let (_directory, path) = fixture(CONNECTIVITY);
    let plan = plan_component_and_item_deletions(
        &path,
        CONNECTIVITY,
        &["R1".to_owned(), "R3".to_owned()],
        &[],
    )
    .unwrap();
    let newer = CONNECTIVITY.replace("(paper \"A4\")", "(paper \"A3\")");
    std::fs::write(&path, &newer).unwrap();

    let refusal = commit_component_deletion(&path, plan)
        .unwrap()
        .expect_err("stale batch must refuse");
    assert_eq!(
        extract_error_kind(&refusal).as_deref(),
        Some("stale_target")
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), newer);
}
