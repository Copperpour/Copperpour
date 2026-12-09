use crate::mcp::protocol::CallToolResult;
use crate::tools::sch_wiring::labels::*;
use crate::tools::sch_wiring::tools;
use crate::tools::ToolContext;
use copperpour_sexp::parser::parse_sexp;
use serde_json::json;

use crate::router::ToolRouter;
use crate::tools::project_file_writer_tests::{served_call, text_of};
use crate::tools::ServerConfig;
use std::sync::Arc;

fn test_ctx() -> ToolContext {
    ToolContext::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::new()),
    )
}

fn sch_with(labels: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("labels.kicad_sch");
    std::fs::write(
        &path,
        format!(
            "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"3af69a4c-1faa-40bd-91dc-c4fc245c4cbd\")\n  (paper \"A4\")\n  (lib_symbols\n  )\n{labels}\n)\n"
        ),
    )
    .unwrap();
    (dir, path)
}

async fn delete(path: &std::path::Path, net: &str, x: f64, y: f64) -> CallToolResult {
    handle_delete_net_label(
        &json!({ "schematic": path.display().to_string(), "net": net, "x": x, "y": y }),
        &test_ctx(),
    )
    .await
    .unwrap()
}

const TWO_PLAIN: &str = "  (label \"VCC\"\n    (at 100 100 0)\n    (uuid \"11111111-1111-1111-1111-111111111111\")\n  )\n  (label \"VCC\"\n    (at 200 100 0)\n    (uuid \"22222222-2222-2222-2222-222222222222\")\n  )";

#[tokio::test]
async fn deletes_the_plain_label_the_add_tool_writes() {
    let (_d, path) = sch_with(TWO_PLAIN);
    let result = delete(&path, "VCC", 200.0, 100.0).await;
    assert!(!result.is_error, "plain (label) blocks must be deletable");

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("(at 100 100 0)"),
        "the label at (100,100) must survive"
    );
    assert!(
        !after.contains("(at 200 100 0)"),
        "the targeted label at (200,100) must be gone"
    );
}

#[tokio::test]
async fn wrong_coordinates_delete_nothing_and_report_the_real_positions() {
    let (_d, path) = sch_with(TWO_PLAIN);
    let before = std::fs::read_to_string(&path).unwrap();

    let result = delete(&path, "VCC", 300.0, 300.0).await;
    assert!(result.is_error, "a miss must not fall back to nearest-wins");

    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected a text result");
    };
    assert!(
        text.contains("100") && text.contains("200"),
        "error should list the actual label positions: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before,
        "file must be untouched when nothing matched"
    );
}

#[tokio::test]
async fn same_name_label_of_another_kind_elsewhere_is_not_collateral() {
    // The old backwards-scan could walk from any occurrence of the quoted
    // name to an unrelated block and delete that instead.
    let (_d, path) = sch_with(
        "  (global_label \"VBUS\"\n    (shape input)\n    (at 50 50 0)\n    (uuid \"33333333-3333-3333-3333-333333333333\")\n  )\n  (label \"VBUS\"\n    (at 150 150 0)\n    (uuid \"44444444-4444-4444-4444-444444444444\")\n  )",
    );

    let result = delete(&path, "VBUS", 150.0, 150.0).await;
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("(global_label \"VBUS\""),
        "the global label at a different position must survive"
    );
    assert!(!after.contains("(at 150 150 0)"));
}

#[tokio::test]
async fn global_and_hierarchical_labels_are_deletable_by_exact_position() {
    for (kind, block) in [
        (
            "global_label",
            "  (global_label \"NET\"\n    (shape input)\n    (at 10 20 0)\n    (uuid \"55555555-5555-5555-5555-555555555555\")\n  )",
        ),
        (
            "hierarchical_label",
            "  (hierarchical_label \"NET\"\n    (shape input)\n    (at 10 20 0)\n    (uuid \"66666666-6666-6666-6666-666666666666\")\n  )",
        ),
    ] {
        let (_d, path) = sch_with(block);
        let result = delete(&path, "NET", 10.0, 20.0).await;
        assert!(!result.is_error, "{kind} should be deletable");
        assert!(!std::fs::read_to_string(&path).unwrap().contains(kind));
    }
}

#[tokio::test]
async fn a_net_name_appearing_in_a_property_does_not_confuse_the_match() {
    // "VCC" also occurs as a symbol property value; only the real label
    // block at the requested position may be deleted.
    let (_d, path) = sch_with(
        "  (symbol\n    (lib_id \"Device:R\")\n    (at 60 60 0)\n    (property \"Value\" \"VCC\"\n      (at 60 62 0)\n    )\n  )\n  (label \"VCC\"\n    (at 100 100 0)\n    (uuid \"77777777-7777-7777-7777-777777777777\")\n  )",
    );

    let result = delete(&path, "VCC", 100.0, 100.0).await;
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("(property \"Value\" \"VCC\""),
        "the symbol property must be untouched"
    );
    assert!(!after.contains("(label \"VCC\""));
}

#[tokio::test]
async fn unknown_net_name_is_an_error() {
    let (_d, path) = sch_with(TWO_PLAIN);
    let result = delete(&path, "NOPE", 100.0, 100.0).await;
    assert!(result.is_error);
}

// ─── shape ─────────────────────────────────────────────────────────────

fn shaped_label(
    path: &std::path::Path,
    label_type: &str,
    shape: serde_json::Value,
) -> serde_json::Value {
    json!({ "schematic": path.display().to_string(), "net": "IFACE", "x": 127.0,
            "y": 97.79, "label_type": label_type, "shape": shape })
}

/// Each of the five shapes is written as given.
#[tokio::test]
async fn add_net_label_writes_each_label_shape() {
    for shape in crate::tools::sch_hierarchy::ALLOWED_PIN_TYPES {
        for label_type in ["hierarchical_label", "global_label"] {
            let (_d, path) = label_move_sheet();
            let args = shaped_label(&path, label_type, json!(shape));
            let result = handle_add_net_label(&args, &test_ctx()).await.unwrap();
            assert!(!result.is_error, "{shape}: {:?}", result.content);
            let tree = parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let written: Vec<_> = tree
                .find_all(label_type)
                .into_iter()
                .filter(|l| l.get(1).and_then(|n| n.as_str()) == Some("IFACE"))
                .map(|l| l.find_str("shape"))
                .collect();
            assert_eq!(written, [Some(*shape)], "{label_type}");
        }
    }
}

/// Any other shape is refused by name on every label type, served and
/// called directly, and nothing is written: KiCad 10.0.6 cannot load a
/// sheet whose label has `bidir`, and kicad-cli crashes plotting a
/// hierarchical label with `dot`.
#[tokio::test]
async fn add_net_label_refuses_another_shape() {
    let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    for (label_type, shape) in [
        ("hierarchical_label", json!("bidir")),
        ("hierarchical_label", json!("dot")),
        ("hierarchical_label", json!(5)),
        ("global_label", json!("dot")),
        ("net_label", json!("bidir")),
    ] {
        let (_d, path) = label_move_sheet();
        let args = shaped_label(&path, label_type, shape.clone());
        let served = crate::tools::project_file_writer_tests::served_call(
            &handler,
            "add_schematic_net_label",
            args.clone(),
        )
        .await;
        let direct = handle_add_net_label(&args, &test_ctx()).await.unwrap();
        for result in [served, direct] {
            assert!(result.is_error, "{label_type} {shape}");
            let text = crate::tools::project_file_writer_tests::text_of(&result);
            let body: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!("shape"), "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        }
    }
}

/// The schema advertises the shapes the handler takes, so dispatch
/// refuses the others before the handler runs.
#[test]
fn add_net_label_advertises_its_shapes() {
    let tool = tools()
        .into_iter()
        .find(|t| t.name == "add_schematic_net_label")
        .unwrap();
    assert_eq!(
        tool.input_schema["properties"]["shape"]["enum"],
        json!(["input", "output", "bidirectional", "tri_state", "passive"])
    );
}

/// A plain label still takes the schema's default shape, and writes none.
#[tokio::test]
async fn add_net_label_still_takes_a_shape_on_a_plain_label() {
    let (_d, path) = label_move_sheet();
    let args = shaped_label(&path, "net_label", json!("input"));
    let result = handle_add_net_label(&args, &test_ctx()).await.unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let tree = parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let label = tree
        .find_all("label")
        .into_iter()
        .find(|l| l.get(1).and_then(|n| n.as_str()) == Some("IFACE"))
        .expect("the plain label");
    assert_eq!(label.find_str("shape"), None);
}

// ─── justify / rotation ────────────────────────────────────────────────

async fn rotate(path: &std::path::Path, net: &str, x: f64, y: f64, rot: f64) -> CallToolResult {
    handle_rotate_label(
        &json!({ "schematic": path.display().to_string(), "net": net,
                 "x": x, "y": y, "rotation": rot }),
        &test_ctx(),
    )
    .await
    .unwrap()
}

fn justify_of(body: &str, net: &str) -> String {
    let start = body.find(&format!("\"{net}\"")).expect("label present");
    let block = &body[start..];
    let end = block.find("(uuid").unwrap_or(block.len());
    match block[..end].find("(justify ") {
        Some(j) => {
            let rest = &block[..end][j + "(justify ".len()..];
            rest[..rest.find(')').unwrap()].trim().to_string()
        }
        None => "<none>".to_string(),
    }
}

#[tokio::test]
async fn rotate_creates_the_effects_block_when_absent() {
    // The shape add_schematic_net_label used to write: no (effects) at all.
    let (_d, path) = sch_with(
        "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 0)\n    (uuid \"88888888-8888-8888-8888-888888888888\")\n  )",
    );
    let result = rotate(&path, "EN", 10.0, 20.0, 180.0).await;
    assert!(!result.is_error);
    let reply: serde_json::Value =
        serde_json::from_str(crate::tools::project_file_writer_tests::text_of(&result)).unwrap();
    assert_eq!(reply["justify"], json!("right"), "{reply}");

    let body = std::fs::read_to_string(&path).unwrap();
    assert!(body.contains("(at 10 20 180)"), "anchor must rotate");
    assert_eq!(
        justify_of(&body, "EN"),
        "right",
        "a 180° label must be right-justified or its text renders backwards"
    );
}

#[tokio::test]
async fn rotate_replaces_an_existing_justify_and_keeps_the_font() {
    let (_d, path) = sch_with(
        "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 0)\n    (effects (font (size 2.54 2.54)) (justify left))\n    (uuid \"99999999-9999-9999-9999-999999999999\")\n  )",
    );
    assert!(!rotate(&path, "EN", 10.0, 20.0, 180.0).await.is_error);

    let body = std::fs::read_to_string(&path).unwrap();
    assert_eq!(justify_of(&body, "EN"), "right");
    assert!(
        body.contains("(size 2.54 2.54)"),
        "the file's own font must be preserved"
    );
    assert_eq!(body.matches("(justify").count(), 1, "no duplicate justify");
}

/// The reply's `justify` is the direction written, not where the label's
/// old justify sat in the file. Both labels of the KiCad-saved sheet
/// carry a justify for the edit to replace.
#[tokio::test]
async fn rotate_reports_the_justify_it_writes() {
    for (net, kind, y, rotation, justify, written) in [
        ("(at 1 2)", "label", 97.79, 180.0, "right", "right bottom"),
        ("PWR", "global_label", 105.41, 90.0, "left", "left"),
    ] {
        let (_d, path) = label_move_sheet();
        let result = rotate(&path, net, 114.3, y, rotation).await;
        let text = crate::tools::project_file_writer_tests::text_of(&result);
        assert!(!result.is_error, "{text}");
        let sheet = std::fs::read_to_string(&path).unwrap();
        assert_eq!(justify_of(&sheet, net), written);
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            body,
            json!({
                "rotated_label": net,
                "type": kind,
                "rotation": rotation,
                "justify": justify
            })
        );
    }
}

#[tokio::test]
async fn rotate_adds_justify_to_an_effects_block_that_lacks_one() {
    let (_d, path) = sch_with(
        "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 0)\n    (effects (font (size 1.27 1.27)))\n    (uuid \"aaaaaaaa-9999-9999-9999-999999999999\")\n  )",
    );
    assert!(!rotate(&path, "EN", 10.0, 20.0, 270.0).await.is_error);
    let body = std::fs::read_to_string(&path).unwrap();
    assert_eq!(justify_of(&body, "EN"), "right", "270° is right-justified");
    assert_eq!(body.matches("(effects").count(), 1);
}

#[tokio::test]
async fn rotating_back_to_zero_restores_left() {
    let (_d, path) = sch_with(
        "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 180)\n    (effects (font (size 1.27 1.27)) (justify right))\n    (uuid \"bbbbbbbb-9999-9999-9999-999999999999\")\n  )",
    );
    assert!(!rotate(&path, "EN", 10.0, 20.0, 0.0).await.is_error);
    assert_eq!(
        justify_of(&std::fs::read_to_string(&path).unwrap(), "EN"),
        "left"
    );
}

#[tokio::test]
async fn plain_labels_keep_the_bottom_alignment_eeschema_writes() {
    let (_d, path) = sch_with(
        "  (label \"MID\"\n    (at 10 20 0)\n    (uuid \"cccccccc-9999-9999-9999-999999999999\")\n  )",
    );
    assert!(!rotate(&path, "MID", 10.0, 20.0, 180.0).await.is_error);
    assert_eq!(
        justify_of(&std::fs::read_to_string(&path).unwrap(), "MID"),
        "right bottom"
    );
}

#[tokio::test]
async fn rotate_reports_real_positions_when_coordinates_miss() {
    let (_d, path) = sch_with(TWO_PLAIN);
    let result = rotate(&path, "VCC", 555.0, 555.0, 180.0).await;
    assert!(result.is_error, "must not rotate the nearest label instead");
}

// ─── batch rotation ────────────────────────────────────────────────────

/// Both labels of the KiCad-saved sheet, each turned to 180.
fn both_labels_turned() -> serde_json::Value {
    json!([
        { "net": "(at 1 2)", "x": 114.3, "y": 97.79, "rotation": 180 },
        { "net": "PWR", "x": 114.3, "y": 105.41, "rotation": 180 }
    ])
}

async fn handler() -> crate::mcp::handler::McpHandler {
    crate::mcp::handler::McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds")
}

async fn batch_rotate(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    labels: serde_json::Value,
) -> CallToolResult {
    served_call(
        handler,
        "batch_rotate_labels",
        json!({ "schematic": path.display().to_string(), "labels": labels }),
    )
    .await
}

/// The rotation in the `(at …)` of the `kind` label named `net`.
fn rotation_of(path: &std::path::Path, kind: &str, net: &str) -> f64 {
    let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    let label = tree
        .find_all(kind)
        .into_iter()
        .find(|l| l.get(1).and_then(|n| n.as_str()) == Some(net))
        .expect("the label");
    label.find("at").and_then(|at| at.get_f64(3)).unwrap()
}

/// Both labels turned in one write: the sheet is what two
/// `rotate_schematic_label` calls make of it, byte for byte.
#[tokio::test]
async fn batch_rotate_labels_turns_every_label() {
    let handler = handler().await;
    let (_d, path) = label_move_sheet();
    let result = batch_rotate(&handler, &path, both_labels_turned()).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
    assert_eq!(body, json!({ "rotated": 2 }));
    assert_eq!(rotation_of(&path, "label", "(at 1 2)"), 180.0);
    assert_eq!(rotation_of(&path, "global_label", "PWR"), 180.0);

    let (_one, single) = label_move_sheet();
    for mut label in both_labels_turned().as_array().unwrap().clone() {
        label["schematic"] = json!(single.display().to_string());
        let result = served_call(&handler, "rotate_schematic_label", label).await;
        assert!(!result.is_error, "{}", text_of(&result));
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        std::fs::read_to_string(&single).unwrap()
    );
}

/// The message of a `stale_target` refusal.
fn stale_message(result: &CallToolResult) -> String {
    let body = crate::tools::project_file_writer_tests::body_of(result);
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    body["message"].as_str().unwrap().to_string()
}

/// A label not found at its position used to be counted and left as it
/// was. It refuses the whole batch by name, first or last, and nothing is
/// written.
#[tokio::test]
async fn batch_rotate_labels_refuses_a_label_it_cannot_find() {
    let handler = handler().await;
    for (missing, refusal) in [
        (1, "labels[1]: No label 'PWR' at (114.3, 0)"),
        (0, "labels[0]: No label '(at 1 2)' at (114.3, 0)"),
    ] {
        let (_d, path) = label_move_sheet();
        let mut labels = both_labels_turned();
        labels[missing]["y"] = json!(0.0);
        let result = batch_rotate(&handler, &path, labels).await;
        assert!(result.is_error, "{}", text_of(&result));
        let text = stale_message(&result);
        assert!(text.starts_with(refusal), "{text}");
        assert!(text.ends_with("No label was rotated."), "{text}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    }
}

/// Two items naming one label would write over each other; the second is
/// refused by name, and nothing is written. Its `y` is the first one's, or
/// within `same_point`'s tolerance of it.
#[tokio::test]
async fn batch_rotate_labels_refuses_a_label_named_twice() {
    let handler = handler().await;
    for y in [97.79, 97.79 + 5e-7] {
        let (_d, path) = label_move_sheet();
        let mut labels = both_labels_turned();
        labels[1] = json!({ "net": "(at 1 2)", "x": 114.3, "y": y, "rotation": 90 });
        let result = batch_rotate(&handler, &path, labels).await;
        assert!(result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!("labels[1]"), "{body}");
        assert_eq!(
            body["error"]["reason"],
            json!("names the same label as labels[0]"),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    }
}

/// A label missing `rotation` used to be counted and left as it was. It
/// is refused by name at the schema gate before anything is written.
#[tokio::test]
async fn batch_rotate_labels_refuses_a_label_missing_a_field() {
    let handler = handler().await;
    let (_d, path) = label_move_sheet();
    let mut labels = both_labels_turned();
    labels[1].as_object_mut().unwrap().remove("rotation");
    let result = batch_rotate(&handler, &path, labels).await;
    assert!(result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
    assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
    assert_eq!(
        body["error"]["field"],
        json!("labels[1].rotation"),
        "{body}"
    );
    assert_eq!(
        body["error"]["reason"],
        json!("\"rotation\" is a required property"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
}

/// The handler refuses the same labels when the schema gate is not in
/// front of it, and a field of the wrong type as well, before the first
/// label is written.
#[tokio::test]
async fn batch_rotate_labels_handler_checks_every_label_first() {
    for (key, value, field) in [
        ("rotation", None, "labels[1].rotation"),
        ("net", None, "labels[1].net"),
        ("rotation", Some(json!("180")), "labels[1].rotation"),
        ("x", Some(json!("114.3")), "labels[1].x"),
    ] {
        let (_d, path) = label_move_sheet();
        let mut labels = both_labels_turned();
        let label = labels[1].as_object_mut().unwrap();
        match value {
            Some(value) => label.insert(key.to_string(), value),
            None => label.remove(key),
        };
        let result = handle_batch_rotate_labels(
            &json!({ "schematic": path.display().to_string(), "labels": labels }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!(field), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    }
}

// ─── rotation by uuid ──────────────────────────────────────────────────

/// The uuids of the KiCad-saved sheet's two labels, and of the wire the
/// first sits on.
const AT_LABEL: &str = "3031ddf4-4f23-44fc-bceb-58bba2ec8575";
const PWR_LABEL: &str = "c6653f40-dca2-48f0-85fa-e9e371c6a1b0";
const AT_WIRE: &str = "1f044f87-1a20-43d1-a365-bf361a33fb02";

const MOVE_UUID_SHEET: &str =
    include_str!("../../../../tests/fixtures/move_label_by_uuid_kicad10.kicad_sch");
const MOVE_INPUT: &str = "b731831b-6493-4eb9-8e60-2f1b77956bad";
const MOVE_OUTPUT: &str = "14c0db89-d736-4b8a-a4d8-814f740c0e39";
const MOVE_WIRE: &str = "41fce114-f799-42d8-9776-598e6fdd61dd";
const MOVE_SYMBOL: &str = "609ed07f-803c-4c15-a3d6-db85e832a334";
const MOVE_PIN: &str = "5191f314-c251-428c-bb18-c4bc355b3bec";
const MOVE_HIER: &str = "98961eb2-0a93-4e64-806c-d44fca7754f5";
const MOVE_LOCAL: &str = "298e36da-38fa-46b8-9de3-68d3353e0e42";

fn move_uuid_sheet(source: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("move-label-by-uuid.kicad_sch");
    std::fs::write(&path, source).unwrap();
    (directory, path)
}

async fn move_label_by_uuid(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    uuid: &str,
    x: f64,
    y: f64,
) -> CallToolResult {
    served_call(
        handler,
        "move_schematic_label",
        json!({ "schematic": path, "uuid": uuid, "x": x, "y": y }),
    )
    .await
}

fn move_reply(result: CallToolResult, is_error: bool) -> serde_json::Value {
    assert_eq!(result.is_error, is_error, "{}", text_of(&result));
    serde_json::from_str(text_of(&result)).unwrap()
}

#[tokio::test]
async fn list_schematic_labels_reports_each_saved_shape() {
    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
    let list = move_reply(
        served_call(
            &handler,
            "list_schematic_labels",
            json!({ "schematic": path }),
        )
        .await,
        false,
    );
    assert_eq!(list["count"], 4);
    let shapes: Vec<_> = list["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["uuid"].as_str().unwrap(),
                row["type"].as_str().unwrap(),
                row.get("shape").map(|s| s.as_str().unwrap()),
            )
        })
        .collect();
    assert_eq!(
        shapes,
        [
            (MOVE_LOCAL, "NetLabel", None),
            (MOVE_OUTPUT, "GlobalLabel", Some("output")),
            (MOVE_INPUT, "GlobalLabel", Some("input")),
            (MOVE_HIER, "HierarchicalLabel", Some("bidirectional")),
        ]
    );
}

#[tokio::test]
async fn move_schematic_label_keeps_the_peer_and_carries_fields() {
    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
    let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
    assert_eq!(
        move_reply(result, false),
        json!({
            "uuid": MOVE_INPUT, "moved": true, "x": 63.5, "y": 50.8
        })
    );
    let expected = MOVE_UUID_SHEET
        .replace("(at 50.8 50.8 180)", "(at 63.5 50.8 180)")
        .replace("(at 50.8 50.8 0)", "(at 63.5 50.8 0)");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
}

#[tokio::test]
async fn move_schematic_label_does_not_write_at_the_same_position() {
    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
    let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
    assert_eq!(move_reply(result, false)["moved"], true);
    let before = std::fs::read_to_string(&path).unwrap();
    // A byte comparison alone would miss publishing identical bytes.
    copperpour_sexp::writer::test_hooks::save_before_compare(&path, MOVE_UUID_SHEET);
    assert_eq!(
        move_reply(
            move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.50001, 50.8).await,
            false
        ),
        json!({ "uuid": MOVE_INPUT, "moved": false, "x": 63.5, "y": 50.8 })
    );
    assert!(copperpour_sexp::writer::test_hooks::armed(&path));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[tokio::test]
async fn move_schematic_label_keeps_a_fields_offset_from_the_anchor() {
    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(LABEL_MOVE);
    let result = move_label_by_uuid(&handler, &path, PWR_LABEL, 116.84, 106.68).await;
    assert_eq!(move_reply(result, false)["moved"], true);
    let expected = LABEL_MOVE
        .replace("(at 114.3 105.41 0)", "(at 116.84 106.68 0)")
        .replace("(at 124.46 101.6 0)", "(at 127 102.87 0)");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
}

#[tokio::test]
async fn move_schematic_label_handles_local_and_hierarchical_labels() {
    let handler = handler().await;
    for (uuid, x) in [(MOVE_LOCAL, 76.2), (MOVE_HIER, 50.8)] {
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        let result = move_label_by_uuid(&handler, &path, uuid, x, 66.04).await;
        assert_eq!(
            move_reply(result, false),
            json!({
                "uuid": uuid, "moved": true, "x": x, "y": 66.04
            })
        );
        let expected =
            MOVE_UUID_SHEET.replace(&format!("(at {x} 63.5 0)"), &format!("(at {x} 66.04 0)"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }
}

#[tokio::test]
async fn move_schematic_label_refuses_unknown_and_wrong_kind_uuids() {
    let handler = handler().await;
    for uuid in ["deadbeef-0000-0000-0000-000000000000", MOVE_SYMBOL] {
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        let result = move_label_by_uuid(&handler, &path, uuid, 63.5, 50.8).await;
        let error = move_reply(result, true);
        assert_eq!(error["error"]["kind"], "stale_target", "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), MOVE_UUID_SHEET);
    }
}

#[tokio::test]
async fn move_schematic_label_refuses_duplicate_uuids() {
    let handler = handler().await;
    for (peer, replacement) in [
        (MOVE_OUTPUT, MOVE_INPUT.to_owned()),
        (MOVE_OUTPUT, format!("{{{MOVE_INPUT}}}")),
        (MOVE_OUTPUT, format!("{{{}}}", MOVE_INPUT.replace('-', ""))),
        (MOVE_WIRE, MOVE_INPUT.to_owned()),
        (MOVE_PIN, MOVE_INPUT.to_ascii_uppercase()),
    ] {
        let source = MOVE_UUID_SHEET.replace(peer, &replacement);
        let (_d, path) = move_uuid_sheet(&source);
        let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
        let error = move_reply(result, true);
        assert_eq!(error["error"]["kind"], "ambiguous_target", "{error}");
        assert_eq!(error["error"]["candidates"].as_array().unwrap().len(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }
    let canonical = "00000000-0000-0000-0000-000000000abc";
    let source = MOVE_UUID_SHEET
        .replace(MOVE_INPUT, canonical)
        .replace(MOVE_OUTPUT, "aBc");
    let (_d, path) = move_uuid_sheet(&source);
    let result = move_label_by_uuid(&handler, &path, canonical, 63.5, 50.8).await;
    let error = move_reply(result, true);
    assert_eq!(error["error"]["kind"], "ambiguous_target", "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

#[tokio::test]
async fn move_schematic_label_accepts_kicads_braced_simple_uuid() {
    let handler = handler().await;
    let braced = format!("{{{}}}", MOVE_INPUT.replace('-', ""));
    let source = MOVE_UUID_SHEET.replace(MOVE_INPUT, &braced);
    let (_d, path) = move_uuid_sheet(&source);
    let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
    assert_eq!(
        move_reply(result, false),
        json!({ "uuid": braced, "moved": true, "x": 63.5, "y": 50.8 })
    );
    let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
    let result = move_label_by_uuid(&handler, &path, &braced, 63.5, 50.8).await;
    assert_eq!(
        move_reply(result, false),
        json!({ "uuid": MOVE_INPUT, "moved": true, "x": 63.5, "y": 50.8 })
    );
}

#[tokio::test]
async fn move_schematic_label_refuses_repeated_identity_or_anchor_records() {
    let handler = handler().await;
    let uuid = format!(r#"(uuid "{MOVE_INPUT}")"#);
    for (before, after) in [
        (
            "(at 50.8 50.8 180)",
            "(at 50.8 50.8 180) (at 52.07 50.8 0)".to_owned(),
        ),
        ("(at 50.8 50.8 180)", "(at 50.8)".to_owned()),
        (
            uuid.as_str(),
            format!("{uuid} (uuid \"deadbeef-0000-0000-0000-000000000000\")"),
        ),
    ] {
        let source = MOVE_UUID_SHEET.replace(before, &after);
        let (_d, path) = move_uuid_sheet(&source);
        for x in [63.5, 50.8] {
            let error = move_reply(
                move_label_by_uuid(&handler, &path, MOVE_INPUT, x, 50.8).await,
                true,
            );
            assert_eq!(error["error"]["kind"], "stale_target", "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        }
    }
}

#[tokio::test]
async fn move_schematic_label_refuses_a_non_schematic_document() {
    let source = format!("(other {MOVE_UUID_SHEET})");
    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(&source);
    let error = move_reply(
        move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await,
        true,
    );
    assert_eq!(error["error"]["kind"], "stale_target", "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

#[tokio::test]
async fn move_schematic_label_refuses_a_destination_or_field_out_of_range() {
    let handler = handler().await;
    for (source, uuid, x, y, axis) in [
        (MOVE_UUID_SHEET, MOVE_LOCAL, 200000.0, 63.5, "x"),
        (MOVE_UUID_SHEET, MOVE_LOCAL, 76.2, 200000.0, "y"),
        // In this KiCad-saved sheet the field is 10.16 mm right of the
        // anchor and 3.81 mm above it. Only the field goes out of range.
        (LABEL_MOVE, PWR_LABEL, 151848.0, 105.41, "x"),
        (LABEL_MOVE, PWR_LABEL, 114.3, -151848.0, "y"),
    ] {
        let (_d, path) = move_uuid_sheet(source);
        let error = move_reply(move_label_by_uuid(&handler, &path, uuid, x, y).await, true);
        assert_eq!(error["error"]["kind"], "invalid_argument", "{error}");
        assert_eq!(error["error"]["field"], axis, "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }
}

#[tokio::test]
async fn move_schematic_label_refuses_when_an_anchor_or_field_cannot_be_edited() {
    let handler = handler().await;
    for (source, reason) in [
        (
            MOVE_UUID_SHEET.replace("(global_label \"SIG_TEST\"", "( global_label \"SIG_TEST\""),
            "Cannot place the saved label at the requested position",
        ),
        (
            MOVE_UUID_SHEET.replace(
                "(property \"Intersheetrefs\"",
                "( property \"Intersheetrefs\"",
            ),
            "Cannot carry all saved label field positions",
        ),
    ] {
        let (_d, path) = move_uuid_sheet(&source);
        let error = move_reply(
            move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await,
            true,
        );
        assert_eq!(error["error"]["kind"], "stale_target", "{error}");
        assert_eq!(error["error"]["reason"], reason);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }
}

#[tokio::test]
async fn move_schematic_label_carries_a_legacy_intersheet_reference() {
    // Switch only the field's encoding in the saved label. KiCad still
    // reads this form, though current KiCad writes the property form.
    let (before, field) = LABEL_MOVE
        .split_once("\t\t(property \"Intersheetrefs\"")
        .unwrap();
    let (_, after) = field.split_once("\n\t\t)\n").unwrap();
    let source = format!("{before}\t\t(iref 124.46 101.6)\n{after}");
    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(&source);
    let result = move_label_by_uuid(&handler, &path, PWR_LABEL, 116.84, 106.68).await;
    assert_eq!(move_reply(result, false)["moved"], true);
    let expected = source
        .replace("(at 114.3 105.41 0)", "(at 116.84 106.68 0)")
        .replace("(iref 124.46 101.6)", "(iref 127 102.87)");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
}

#[tokio::test]
async fn move_schematic_label_reports_an_unverified_write_as_uncertain() {
    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
    copperpour_sexp::writer::test_hooks::save_after_replace(&path, MOVE_UUID_SHEET);
    let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
    let error = move_reply(result, true);
    assert_eq!(
        error["error"]["kind"], "mutation_outcome_uncertain",
        "{error}"
    );
    assert_eq!(
        error["error"]["operation"], "move_schematic_label",
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), MOVE_UUID_SHEET);
}

#[tokio::test]
#[ignore = "requires KiCad CLI; run with TEST_KICAD_CLI if not on PATH"]
async fn move_schematic_label_keeps_kicad_netlist() {
    use std::{path::Path, process::Command};

    let netlist = |path: &Path| {
        let cli = crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into());
        let output = path.with_extension("net");
        let run = Command::new(cli)
            .args(["sch", "export", "netlist", "-o"])
            .arg(&output)
            .arg(path)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let tree = parse_sexp(&std::fs::read_to_string(output).unwrap()).unwrap();
        let nets = tree.find("nets").unwrap();
        let net = nets.find("net").unwrap();
        assert_eq!(net.find_str("name"), Some("SIG_TEST"));
        let pin = net.find("node").unwrap();
        assert_eq!(
            (pin.find_str("ref"), pin.find_str("pin")),
            (Some("J1"), Some("1"))
        );
        (tree.find("components").unwrap().clone(), nets.clone())
    };

    let handler = handler().await;
    let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
    let before = netlist(&path);
    let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
    assert_eq!(move_reply(result, false)["moved"], true);
    assert_eq!(netlist(&path), before);
}

async fn rotate_label(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    mut args: serde_json::Value,
) -> CallToolResult {
    args["schematic"] = json!(path.display().to_string());
    served_call(handler, "rotate_schematic_label", args).await
}

/// A label named by its uuid turns as it does named by net and position:
/// the same reply, and the same sheet byte for byte.
#[tokio::test]
async fn rotate_schematic_label_takes_a_uuid() {
    let handler = handler().await;
    for (uuid, net, y) in [(AT_LABEL, "(at 1 2)", 97.79), (PWR_LABEL, "PWR", 105.41)] {
        let (_d, by_uuid) = label_move_sheet();
        let (_e, by_position) = label_move_sheet();
        let one = rotate_label(&handler, &by_uuid, json!({ "uuid": uuid, "rotation": 180 })).await;
        assert!(!one.is_error, "{}", text_of(&one));
        let args = json!({ "net": net, "x": 114.3, "y": y, "rotation": 180 });
        let other = rotate_label(&handler, &by_position, args).await;
        assert!(!other.is_error, "{}", text_of(&other));
        assert_eq!(text_of(&one), text_of(&other));
        let turned = std::fs::read_to_string(&by_uuid).unwrap();
        assert_eq!(turned, std::fs::read_to_string(&by_position).unwrap());
        assert_ne!(turned, LABEL_MOVE);
    }
}

/// A uuid that is no label's, here the wire's under the first label, is
/// refused by either tool, the batch naming its item, first or last.
/// Nothing is written.
#[tokio::test]
async fn rotate_tools_refuse_a_uuid_not_on_the_sheet() {
    let handler = handler().await;
    let (_d, path) = label_move_sheet();
    let result = rotate_label(&handler, &path, json!({ "uuid": AT_WIRE, "rotation": 180 })).await;
    assert!(result.is_error, "{}", text_of(&result));
    assert_eq!(
        stale_message(&result),
        format!("No label with uuid '{AT_WIRE}' in this schematic")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    for missing in [1, 0] {
        let (_d, path) = label_move_sheet();
        let mut labels = both_labels_turned();
        labels[missing] = json!({ "uuid": AT_WIRE, "rotation": 180 });
        let result = batch_rotate(&handler, &path, labels).await;
        assert!(result.is_error, "{}", text_of(&result));
        assert_eq!(
            stale_message(&result),
            format!(
                "labels[{missing}]: No label with uuid '{AT_WIRE}' in this schematic. \
                 No label was rotated."
            )
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    }
}

/// `uuid` is given alone, and `net` goes with `x` and `y`, worded as
/// rename_schematic_net_label words them. A batch item's refusal names it.
/// Nothing is written.
#[tokio::test]
async fn rotate_tools_take_uuid_alone_or_net_with_x_and_y() {
    let handler = handler().await;
    let alone = "is given alone; net with x and y chooses the label instead";
    for (label, field, reason) in [
        (
            json!({ "uuid": AT_LABEL, "net": "(at 1 2)" }),
            "uuid",
            alone,
        ),
        (json!({ "uuid": AT_LABEL, "x": 114.3 }), "uuid", alone),
        (json!({ "uuid": AT_LABEL, "y": 97.79 }), "uuid", alone),
        (json!({}), "net", "give uuid, or net with x and y"),
        (json!({ "net": "(at 1 2)" }), "net", "goes with x and y"),
        (
            json!({ "net": "(at 1 2)", "x": 114.3 }),
            "y",
            "missing or not a number",
        ),
    ] {
        let mut label = label;
        label["rotation"] = json!(180);
        let (_d, path) = label_move_sheet();
        let single = rotate_label(&handler, &path, label.clone()).await;
        let (_e, batch_path) = label_move_sheet();
        let labels = json!([both_labels_turned()[1].clone(), label]);
        let batch = batch_rotate(&handler, &batch_path, labels).await;
        for (result, field) in [
            (single, field.to_string()),
            (batch, format!("labels[1].{field}")),
        ] {
            assert!(result.is_error, "{}", text_of(&result));
            let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(body["error"]["reason"], json!(reason), "{body}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        assert_eq!(std::fs::read_to_string(&batch_path).unwrap(), LABEL_MOVE);
    }
}

/// The single tool's handler refuses a field of the wrong type when the
/// schema gate is not in front of it, before anything is written.
#[tokio::test]
async fn rotate_schematic_label_handler_checks_the_label_first() {
    for (key, value, field) in [
        ("x", json!("114.3"), "x"),
        ("y", json!("97.79"), "y"),
        ("net", json!(7), "net"),
        ("rotation", json!("180"), "rotation"),
    ] {
        let (_d, path) = label_move_sheet();
        let mut args = json!({
            "schematic": path.display().to_string(),
            "net": "(at 1 2)", "x": 114.3, "y": 97.79, "rotation": 180
        });
        args[key] = value;
        let result = handle_rotate_label(&args, &test_ctx()).await.unwrap();
        assert!(result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!(field), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    }
}

/// A batch takes a label by uuid beside one by net and position, and the
/// sheet is the one net and position alone make.
#[tokio::test]
async fn batch_rotate_labels_takes_a_uuid() {
    let handler = handler().await;
    let (_d, path) = label_move_sheet();
    let mut labels = both_labels_turned();
    labels[0] = json!({ "uuid": AT_LABEL, "rotation": 180 });
    let result = batch_rotate(&handler, &path, labels).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
    assert_eq!(body, json!({ "rotated": 2 }));
    let (_e, by_position) = label_move_sheet();
    let result = batch_rotate(&handler, &by_position, both_labels_turned()).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        std::fs::read_to_string(&by_position).unwrap()
    );
}

/// One label named twice, by uuid both times or by uuid once and by net
/// and position once, is refused as a label named twice by position is.
#[tokio::test]
async fn batch_rotate_labels_refuses_a_uuid_naming_a_label_twice() {
    let handler = handler().await;
    let by_uuid = json!({ "uuid": AT_LABEL, "rotation": 90 });
    let by_position = json!({ "net": "(at 1 2)", "x": 114.3, "y": 97.79, "rotation": 90 });
    for (first, second) in [
        (&by_uuid, &by_uuid),
        (&by_uuid, &by_position),
        (&by_position, &by_uuid),
    ] {
        let (_d, path) = label_move_sheet();
        let labels = json!([first, both_labels_turned()[1].clone(), second]);
        let result = batch_rotate(&handler, &path, labels).await;
        assert!(result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!("labels[2]"), "{body}");
        assert_eq!(
            body["error"]["reason"],
            json!("names the same label as labels[0]"),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    }
}

/// The KiCad-saved sheet with a plain label `PWR` on the global label
/// `PWR`'s anchor, and the plain label's uuid.
const COINCIDENT: &str =
    include_str!("../../../../tests/fixtures/coincident_labels_kicad10.kicad_sch");
const PLAIN_PWR: &str = "0d4d3a43-7e99-4613-b6d3-aa71f4b45928";

fn coincident_sheet() -> (tempfile::TempDir, std::path::PathBuf) {
    let (dir, path) = sch_with("");
    std::fs::write(&path, COINCIDENT).unwrap();
    (dir, path)
}

/// Two labels of one name on one anchor, which net and position cannot
/// tell apart: each turns alone by its uuid, the other left as it was, and
/// one batch turns both.
#[tokio::test]
async fn a_uuid_turns_one_of_two_labels_on_one_anchor() {
    let handler = handler().await;
    for (uuid, turned, kept) in [
        (PWR_LABEL, "global_label", "label"),
        (PLAIN_PWR, "label", "global_label"),
    ] {
        let (_d, path) = coincident_sheet();
        let args = json!({ "uuid": uuid, "rotation": 180 });
        let result = rotate_label(&handler, &path, args).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(rotation_of(&path, turned, "PWR"), 180.0);
        assert_eq!(rotation_of(&path, kept, "PWR"), 0.0);
    }
    let (_d, path) = coincident_sheet();
    let labels = json!([
        { "uuid": PWR_LABEL, "rotation": 180 },
        { "uuid": PLAIN_PWR, "rotation": 90 }
    ]);
    let result = batch_rotate(&handler, &path, labels).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
    assert_eq!(body, json!({ "rotated": 2 }));
    assert_eq!(rotation_of(&path, "global_label", "PWR"), 180.0);
    assert_eq!(rotation_of(&path, "label", "PWR"), 90.0);
}

// ─── move by offset ────────────────────────────────────────────────────

#[tokio::test]
async fn move_labels_by_offset_actually_moves_every_matching_label() {
    let (_d, path) = sch_with(TWO_PLAIN);
    let result = handle_move_labels_by_offset(
        &json!({ "schematic": path.display().to_string(), "net": "VCC", "dx": 2.54, "dy": -1.27 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("(at 102.54 98.73 0)"),
        "first label moved: {after}"
    );
    assert!(
        after.contains("(at 202.54 98.73 0)"),
        "second label moved: {after}"
    );
}

/// `167.64 - 5.08` is `162.55999999999997` in `f64`. KiCad writes the
/// label at `(at 142.24 162.56 0)` when it resaves the moved sheet, which
/// is what the file must already say (#766).
#[tokio::test]
async fn move_labels_by_offset_writes_the_coordinates_kicad_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("written_coordinates_kicad10.kicad_sch");
    std::fs::write(
        &path,
        include_str!("../../../../tests/fixtures/written_coordinates_kicad10.kicad_sch"),
    )
    .unwrap();
    let result = handle_move_labels_by_offset(
        &json!({ "schematic": path.display().to_string(), "net": "SIG", "dx": 2.54, "dy": -5.08 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("(at 142.24 162.56 0)"), "{after}");
}

#[tokio::test]
async fn move_labels_by_offset_errors_on_unknown_net() {
    let (_d, path) = sch_with(TWO_PLAIN);
    let before = std::fs::read_to_string(&path).unwrap();
    let result = handle_move_labels_by_offset(
        &json!({ "schematic": path.display().to_string(), "net": "NOPE", "dx": 1.0, "dy": 1.0 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error, "zero matches must not report success");
    assert_eq!(before, std::fs::read_to_string(&path).unwrap());
}

const LABEL_MOVE: &str = include_str!("../../../../tests/fixtures/label_move_kicad10.kicad_sch");

fn label_move_sheet() -> (tempfile::TempDir, std::path::PathBuf) {
    let (dir, path) = sch_with("");
    std::fs::write(&path, LABEL_MOVE).unwrap();
    (dir, path)
}

async fn move_label(path: &std::path::Path, net: &str, dx: f64, dy: f64) -> String {
    let result = handle_move_labels_by_offset(
        &json!({ "schematic": path.display().to_string(), "net": net, "dx": dx, "dy": dy }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["moved_labels"], 1);
    std::fs::read_to_string(path).unwrap()
}

/// The label named `(at 1 2)` moves 2.54mm along its wire and keeps its
/// name, which is the only line that changes (#803).
#[tokio::test]
async fn move_labels_by_offset_moves_a_label_whose_name_reads_at() {
    let (_d, path) = label_move_sheet();

    let after = move_label(&path, "(at 1 2)", 2.54, 0.0).await;
    let expected = LABEL_MOVE.replace(
        "(label \"(at 1 2)\"\n\t\t(at 114.3 97.79 0)",
        "(label \"(at 1 2)\"\n\t\t(at 116.84 97.79 0)",
    );
    assert_ne!(expected, LABEL_MOVE);
    assert_eq!(after, expected);
}

/// Moving both labels gives the committed result, which KiCad resaves
/// byte for byte: `PWR`'s Intersheetrefs field moves with its anchor,
/// as KiCad's own move takes it (#803).
#[tokio::test]
async fn move_labels_by_offset_moves_a_global_labels_fields() {
    let (_d, path) = label_move_sheet();

    move_label(&path, "(at 1 2)", 2.54, 0.0).await;
    let after = move_label(&path, "PWR", 2.54, 0.0).await;
    assert_eq!(
        after,
        include_str!("../../../../tests/fixtures/label_move_kicad10.moved.kicad_sch")
    );
}

/// `114.3 - 2.54` is `111.75999999999999` in `f64`. A moved field is
/// written without that noise, like the anchor (#803).
#[tokio::test]
async fn move_labels_by_offset_writes_field_positions_kicad_writes() {
    let (_d, path) = label_move_sheet();

    let after = move_label(&path, "PWR", -2.54, -2.54).await;
    assert!(after.contains("(at 111.76 102.87 0)"), "{after}");
    assert!(after.contains("(at 121.92 99.06 0)"), "{after}");
    assert!(!after.contains("9999"), "{after}");
}

/// The same move through `tools/call`, as a client sends it (#803).
#[tokio::test]
async fn move_labels_by_offset_through_the_served_dispatch() {
    let (_d, path) = label_move_sheet();
    let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds");

    for net in ["(at 1 2)", "PWR"] {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 803,
                "method": "tools/call",
                "params": {
                    "name": "move_labels_by_offset",
                    "arguments": {
                        "schematic": path.display().to_string(),
                        "net": net, "dx": 2.54, "dy": 0
                    }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        include_str!("../../../../tests/fixtures/label_move_kicad10.moved.kicad_sch")
    );
}

#[tokio::test]
async fn move_labels_by_offset_accepts_both_spellings_of_an_escaped_name() {
    let (_dir, path) = label_move_sheet();
    let handler = handler().await;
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
    let reporter =
        crate::tools::pcb_routing_items::tests::isolated_reporter(&handler, path.parent().unwrap());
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

/// Readback refuses the file the text search used to write: the label
/// renamed `(at 116.84 97.79 0)` and left at (114.3, 97.79) (#803).
#[test]
fn labels_landed_refuses_a_renamed_label() {
    let moved = include_str!("../../../../tests/fixtures/label_move_kicad10.moved.kicad_sch");
    let target = [(116.84, 97.79)];
    assert!(labels_landed(moved, "(at 1 2)", &target));

    let renamed = LABEL_MOVE.replace("(label \"(at 1 2)\"", "(label \"(at 116.84 97.79 0)\"");
    assert_ne!(renamed, LABEL_MOVE);
    assert!(!labels_landed(&renamed, "(at 1 2)", &target));
    assert!(!labels_landed(LABEL_MOVE, "(at 1 2)", &target));
}
