//! `sch_wiring` refusals carry a typed `error.kind` through served dispatch
//! (#741), and leave the sheet untouched. The sheets are KiCad 10 resaves:
//! `coincident_labels_kicad10.kicad_sch` (two wires, a plain and a global
//! label `PWR` on one anchor) and `no_connect_carry_kicad10.kicad_sch`.

use crate::mcp::handler::McpHandler;
use crate::test_support::{body_of, served_call};
use crate::tools::ServerConfig;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const WIRE_UUID: &str = "1f044f87-1a20-43d1-a365-bf361a33fb02";
const SHEET_UUID: &str = "afdd538f-650b-442f-9e9d-dcbd035eb96c";
const GLOBAL_PWR_UUID: &str = "c6653f40-dca2-48f0-85fa-e9e371c6a1b0";
const MISSING_UUID: &str = "00000000-0000-0000-0000-000000000741";

use copperpour_tool_api::test_support::read_fixture as fixture;

fn sheet(source: &str) -> (tempfile::TempDir, PathBuf) {
    copperpour_tool_api::test_support::temp_file("sheet.kicad_sch", source)
}

use crate::tools::sch_wiring::test_support::handler;

/// The body of a refused `tools/call`, after checking that the sheet still
/// holds `before`.
async fn refusal(
    handler: &McpHandler,
    path: &Path,
    before: &str,
    name: &str,
    mut arguments: Value,
) -> Value {
    arguments["schematic"] = json!(path.to_str().unwrap());
    let result = served_call(handler, name, arguments).await;
    assert!(result.is_error, "{name} did not refuse");
    let body = body_of(&result);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        before,
        "{name} wrote"
    );
    body
}

fn assert_stale(body: &Value, target: &str, message: &str) {
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(body["error"]["target"], target, "{body}");
    assert_eq!(body["message"], message, "{body}");
    assert_eq!(body["error"]["reason"], message, "{body}");
}

async fn assert_wire_delete(tool: &str, source: &str, uuid: &str) {
    let (_dir, path) = sheet(source);
    let mut arguments = if tool == "batch_delete_schematic_wire" {
        json!({ "uuids": [uuid] })
    } else {
        json!({ "uuid": uuid })
    };
    arguments["schematic"] = json!(path.to_str().unwrap());
    let result = served_call(&handler().await, tool, arguments).await;
    assert!(!result.is_error, "{tool} with {uuid}: {:?}", result.content);
    if tool == "batch_delete_schematic_wire" {
        let body = body_of(&result);
        assert_eq!(body["deleted"], 1);
        assert_eq!(body["errors"], json!([]));
    }
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        without_first_wire(source),
        "{tool}"
    );
}

fn without_first_wire(source: &str) -> String {
    // The fixture has adjacent wire blocks. Only the first should go.
    let (before, wires) = source.split_once("\n\t(wire\n").unwrap();
    let (_, after) = wires.split_once("\n\t(wire\n").unwrap();
    format!("{before}\n\t(wire\n{after}")
}

fn wire_uuid_shared_with_sheet() -> String {
    fixture("coincident_labels_kicad10.kicad_sch").replace(WIRE_UUID, SHEET_UUID)
}

fn wire_uuid_unquoted() -> String {
    fixture("coincident_labels_kicad10.kicad_sch").replace(
        &format!(r#"(uuid "{WIRE_UUID}")"#),
        &format!("(uuid {WIRE_UUID})"),
    )
}

#[tokio::test]
async fn delete_wire_by_uuid_shared_with_sheet() {
    assert_wire_delete(
        "delete_schematic_wire",
        &wire_uuid_shared_with_sheet(),
        SHEET_UUID,
    )
    .await;
}

#[tokio::test]
async fn batch_delete_wire_by_uuid_shared_with_sheet() {
    assert_wire_delete(
        "batch_delete_schematic_wire",
        &wire_uuid_shared_with_sheet(),
        SHEET_UUID,
    )
    .await;
}

#[tokio::test]
async fn delete_wire_by_unquoted_uuid() {
    assert_wire_delete("delete_schematic_wire", &wire_uuid_unquoted(), WIRE_UUID).await;
}

#[tokio::test]
async fn batch_delete_wire_by_unquoted_uuid() {
    assert_wire_delete(
        "batch_delete_schematic_wire",
        &wire_uuid_unquoted(),
        WIRE_UUID,
    )
    .await;
}

async fn assert_duplicate_wire_refusal(tool: &str, arguments: Value) {
    let source =
        wire_uuid_shared_with_sheet().replace("9f3ae394-59a4-4621-b263-3c87d6b07268", SHEET_UUID);
    let (_dir, path) = sheet(&source);
    let body = refusal(&handler().await, &path, &source, tool, arguments).await;
    assert_eq!(
        body["error"],
        json!({
            "kind": "plan_blocked",
            "operation": tool,
            "reasons": [format!("Wire UUID '{SHEET_UUID}' is shared by multiple wires; repair the duplicate UUIDs")],
        }),
        "{body}"
    );
}

#[tokio::test]
async fn delete_wire_refuses_a_uuid_on_two_wires() {
    assert_duplicate_wire_refusal("delete_schematic_wire", json!({ "uuid": SHEET_UUID })).await;
}

#[tokio::test]
async fn batch_delete_wire_refuses_a_uuid_on_two_wires() {
    assert_duplicate_wire_refusal(
        "batch_delete_schematic_wire",
        json!({ "uuids": [SHEET_UUID] }),
    )
    .await;
}

#[tokio::test]
async fn batch_delete_wire_skips_duplicate_uuid_and_deletes_unique_wire() {
    // This KiCad-resaved sheet has the three wires needed for a mixed batch.
    let unique = "7d5cb83f-bb17-497c-b762-4faa9ceedf8d";
    let duplicate = "ad391354-ca5d-4f43-aea8-e28f3eea8814";
    let source = fixture("route_obstacles_kicad10.kicad_sch")
        .replace("eff54643-a648-435c-85ce-17c1551ba463", duplicate);
    let (_dir, path) = sheet(&source);
    let result = served_call(
        &handler().await,
        "batch_delete_schematic_wire",
        json!({ "schematic": path, "uuids": [duplicate, unique] }),
    )
    .await;
    assert!(!result.is_error, "{:?}", result.content);
    let body = body_of(&result);
    assert_eq!(body["deleted"], 1);
    assert_eq!(
        body["errors"],
        json!([format!(
            "Wire UUID '{duplicate}' is shared by multiple wires; repair the duplicate UUIDs"
        )])
    );
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        without_first_wire(&source)
    );
}

#[tokio::test]
async fn wire_refusals_are_typed() {
    let source = fixture("coincident_labels_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let handler = handler().await;

    let body = refusal(
        &handler,
        &path,
        &source,
        "delete_schematic_wire",
        json!({ "uuid": MISSING_UUID }),
    )
    .await;
    assert_stale(
        &body,
        &format!("wire {MISSING_UUID}"),
        &format!("Wire UUID '{MISSING_UUID}' not found"),
    );

    // No identity names `uuid`; some coordinates name the first missing one.
    for (arguments, field) in [
        (json!({}), "uuid"),
        (json!({ "x1": 1.0, "y1": 2.0, "y2": 3.0 }), "x2"),
    ] {
        let body = refusal(&handler, &path, &source, "delete_schematic_wire", arguments).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
    }

    // A label's uuid, and endpoints no wire has.
    for (arguments, target) in [
        (
            json!({ "uuid": GLOBAL_PWR_UUID }),
            format!("wire {GLOBAL_PWR_UUID}"),
        ),
        (
            json!({ "x1": 0.0, "y1": 0.0, "x2": 1.0, "y2": 1.0 }),
            "wire (0, 0)-(1, 1)".to_string(),
        ),
    ] {
        let body = refusal(&handler, &path, &source, "delete_schematic_wire", arguments).await;
        assert_stale(
            &body,
            &target,
            "Cannot locate a wire block matching the requested identity",
        );
    }

    let body = refusal(
        &handler,
        &path,
        &source,
        "batch_delete_schematic_wire",
        json!({ "uuids": [MISSING_UUID] }),
    )
    .await;
    assert_stale(
        &body,
        "uuids",
        &format!("No wires deleted: Wire UUID '{MISSING_UUID}' not found"),
    );

    let body = refusal(
        &handler,
        &path,
        &source,
        "split_wire_at_point",
        json!({ "x": 50.0, "y": 50.0 }),
    )
    .await;
    assert_stale(
        &body,
        "wire through (50, 50)",
        "No wire found passing through that point",
    );
}

/// A wire the quoted-uuid text search misses: its uuid unquoted, as KiCad
/// wrote before version 8, or repeated by the sheet earlier in the file. The
/// split finds it by its endpoints.
#[tokio::test]
async fn split_finds_a_wire_its_uuid_search_misses() {
    let quoted = format!(r#"(uuid "{WIRE_UUID}")"#);
    let fixture = fixture("coincident_labels_kicad10.kicad_sch");
    let handler = handler().await;
    for source in [
        fixture.replace(&quoted, &format!("(uuid {WIRE_UUID})")),
        fixture.replace(WIRE_UUID, SHEET_UUID),
    ] {
        let (_dir, path) = sheet(&source);
        let result = served_call(
            &handler,
            "split_wire_at_point",
            json!({ "schematic": path.to_str().unwrap(), "x": 120.0, "y": 97.79 }),
        )
        .await;
        assert!(!result.is_error, "{}", body_of(&result));
        let after = std::fs::read_to_string(&path).unwrap();
        let wires = copperpour_sexp::schematic::extract_wires(
            &copperpour_sexp::parser::parse_sexp(&after).unwrap(),
        );
        assert_eq!(wires.len(), 3, "the wire is now two halves");
    }
}

#[tokio::test]
async fn label_refusals_are_typed() {
    let source = fixture("coincident_labels_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let handler = handler().await;

    let body = refusal(
        &handler,
        &path,
        &source,
        "delete_schematic_net_label",
        json!({ "net": "NOPE", "x": 0.0, "y": 0.0 }),
    )
    .await;
    assert_stale(
        &body,
        "label 'NOPE' at (0, 0)",
        "No label named 'NOPE' in this schematic",
    );

    let body = refusal(
        &handler,
        &path,
        &source,
        "delete_schematic_net_label",
        json!({ "net": "PWR", "x": 0.0, "y": 0.0 }),
    )
    .await;
    assert_stale(
        &body,
        "label 'PWR' at (0, 0)",
        "No label 'PWR' at (0, 0). Found 2 label(s) named 'PWR': \
         label at (114.3, 105.41); global_label at (114.3, 105.41)",
    );

    // The plain and the global `PWR` share one anchor, and the tool takes no
    // uuid to choose by.
    let body = refusal(
        &handler,
        &path,
        &source,
        "delete_schematic_net_label",
        json!({ "net": "PWR", "x": 114.3, "y": 105.41 }),
    )
    .await;
    let message = "2 labels named 'PWR' share position (114.3, 105.41) — delete by uuid is \
                   not supported yet; remove the duplicates in eeschema";
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], "delete_schematic_net_label");
    assert_eq!(body["error"]["reasons"], json!([message]));
    assert_eq!(body["message"], message);

    let body = refusal(
        &handler,
        &path,
        &source,
        "rotate_schematic_label",
        json!({ "uuid": MISSING_UUID, "rotation": 90 }),
    )
    .await;
    assert_stale(
        &body,
        &format!("label {MISSING_UUID}"),
        &format!("No label with uuid '{MISSING_UUID}' in this schematic"),
    );

    let body = refusal(
        &handler,
        &path,
        &source,
        "rotate_schematic_label",
        json!({ "net": "PWR", "x": 0.0, "y": 0.0, "rotation": 90 }),
    )
    .await;
    assert_stale(
        &body,
        "label 'PWR' at (0, 0)",
        "No label 'PWR' at (0, 0). Found: \
         label at (114.3, 105.41); global_label at (114.3, 105.41)",
    );

    let body = refusal(
        &handler,
        &path,
        &source,
        "batch_rotate_labels",
        json!({ "labels": [
            { "uuid": GLOBAL_PWR_UUID, "rotation": 180 },
            { "net": "NOPE", "x": 1.0, "y": 2.0, "rotation": 90 }
        ] }),
    )
    .await;
    assert_stale(
        &body,
        "label 'NOPE' at (1, 2)",
        "labels[1]: No label named 'NOPE' in this schematic. No label was rotated.",
    );

    let body = refusal(
        &handler,
        &path,
        &source,
        "move_labels_by_offset",
        json!({ "net": "NOPE", "dx": 1.0, "dy": 1.0 }),
    )
    .await;
    assert_stale(
        &body,
        "label 'NOPE'",
        "No label named 'NOPE' in this schematic",
    );
}

#[tokio::test]
async fn no_connect_refusals_are_typed() {
    let source = fixture("no_connect_carry_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let handler = handler().await;

    let body = refusal(
        &handler,
        &path,
        &source,
        "delete_no_connect",
        json!({ "x": 1.0, "y": 2.0 }),
    )
    .await;
    assert_stale(
        &body,
        "no_connect at (1, 2)",
        "No-connect not found at that position",
    );

    let body = refusal(
        &handler,
        &path,
        &source,
        "batch_delete_no_connect",
        json!({ "positions": [{ "x": 1.0, "y": 2.0 }] }),
    )
    .await;
    assert_stale(
        &body,
        "positions",
        "No no-connects deleted: No no-connect at (1, 2)",
    );

    // A bad item is the caller's to fix, even beside a missing marker.
    let body = refusal(
        &handler,
        &path,
        &source,
        "batch_delete_no_connect",
        json!({ "positions": [{ "x": 1.0, "y": 2.0 }, { "x": 1.0 }] }),
    )
    .await;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "positions[1]", "{body}");
}

/// Dispatch checks `positions` against the schema first, so only a direct
/// call reaches the handler's own check.
#[tokio::test]
async fn batch_add_no_connect_without_positions_is_invalid_argument() {
    let source = fixture("no_connect_carry_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let ctx = crate::tools::ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );
    let result =
        super::handle_batch_add_no_connect(&json!({ "schematic": path.to_str().unwrap() }), &ctx)
            .await
            .unwrap();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

#[tokio::test]
async fn connect_to_net_names_the_missing_half_of_a_pin() {
    let source = fixture("coincident_labels_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let handler = handler().await;
    for (given, missing) in [
        (json!({ "reference": "R1" }), "pin_number"),
        (json!({ "pin_number": "1" }), "reference"),
    ] {
        let mut arguments = given;
        arguments["net"] = json!("N");
        let body = refusal(&handler, &path, &source, "connect_to_net", arguments).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], missing, "{body}");
        assert_eq!(
            body["message"],
            "'reference' and 'pin_number' must be given together"
        );
    }
}

const LOCAL_PWR_UUID: &str = "0d4d3a43-7e99-4613-b6d3-aa71f4b45928";

fn assert_ambiguous_pwr(body: &Value) {
    assert_eq!(
        body["error"],
        json!({
            "kind": "ambiguous_target",
            "target": "label 'PWR' at (114.3, 105.41)",
            "candidates": [LOCAL_PWR_UUID, GLOBAL_PWR_UUID],
        }),
        "{body}"
    );
}

#[tokio::test]
async fn rotate_label_refuses_coincident_labels_and_accepts_uuid() {
    let source = fixture("coincident_labels_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let handler = handler().await;
    let body = refusal(
        &handler,
        &path,
        &source,
        "rotate_schematic_label",
        json!({ "net": "PWR", "x": 114.3, "y": 105.41, "rotation": 90 }),
    )
    .await;
    assert_ambiguous_pwr(&body);

    let result = served_call(
        &handler,
        "rotate_schematic_label",
        json!({ "schematic": path, "uuid": body["error"]["candidates"][1], "rotation": 90 }),
    )
    .await;
    assert!(!result.is_error, "{:?}", result.content);
    let after = std::fs::read_to_string(path).unwrap();
    let tree = copperpour_sexp::parser::parse_sexp(&after).unwrap();
    for (tag, uuid, angle) in [
        ("label", LOCAL_PWR_UUID, 0.0),
        ("global_label", GLOBAL_PWR_UUID, 90.0),
    ] {
        let label = tree
            .find_all(tag)
            .into_iter()
            .find(|node| node.find_str("uuid") == Some(uuid))
            .unwrap();
        assert_eq!(label.find("at").unwrap().get_f64(3), Some(angle), "{uuid}");
    }
}

#[tokio::test]
async fn batch_rotate_labels_refuses_coincident_labels_without_writing() {
    let source = fixture("coincident_labels_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let body = refusal(
        &handler().await,
        &path,
        &source,
        "batch_rotate_labels",
        json!({ "labels": [
            { "net": "(at 1 2)", "x": 114.3, "y": 97.79, "rotation": 180 },
            { "net": "PWR", "x": 114.3, "y": 105.41, "rotation": 90 }
        ] }),
    )
    .await;
    assert_ambiguous_pwr(&body);
    assert_eq!(
        body["message"],
        "labels[1]: 2 labels named 'PWR' share (114.3, 105.41); choose the label by uuid. No label was rotated."
    );
}

/// #1516: a directory or a malformed sheet is the shared loader's typed
/// refusal in `connect_pins`, as in the other connect tools, still inside
/// its `failed` preflight `outcome`. Nothing is written. A missing sheet is
/// `connect_pins_reports_a_failed_read_without_creating_a_sheet`.
#[tokio::test]
async fn connect_pins_unreadable_schematic_is_typed_in_its_outcome() {
    let handler = handler().await;
    let refuse = |path: &Path| {
        let path = path.to_path_buf();
        let handler = &handler;
        async move {
            let arguments =
                json!({"schematic": path, "ref1": "R1", "pin1": "1", "ref2": "R1", "pin2": "2"});
            let result = served_call(handler, "connect_pins", arguments).await;
            assert!(result.is_error, "{result:?}");
            let body = body_of(&result);
            assert_eq!(body["outcome"]["status"], "failed", "{body}");
            assert_eq!(body["outcome"]["source"], "preflight", "{body}");
            assert_eq!(body["outcome"]["completed"], 0, "{body}");
            assert_eq!(body["outcome"]["target"], json!(path.display().to_string()));
            assert_eq!(body["outcome"]["retry"]["scope"], "whole_request", "{body}");
            body
        }
    };

    let dir = tempfile::tempdir().unwrap();
    let body = refuse(dir.path()).await;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "schematic", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.contains("got a directory"), "{body}");

    let source = fixture("coincident_labels_kicad10.kicad_sch");
    let truncated: String = source.chars().take(source.chars().count() / 2).collect();
    let mut non_utf8 = source.clone().into_bytes();
    non_utf8.extend_from_slice(&[0xff, 0xfe]);
    let board = fixture("inner_layer_flip_front.kicad_pcb");
    let (_sheet_dir, path) = sheet(&source);
    for (bytes, needle) in [
        (board.into_bytes(), "expected a (kicad_sch ...) document"),
        (truncated.into_bytes(), "Cannot parse schematic"),
        (non_utf8, "UTF-8"),
    ] {
        std::fs::write(&path, &bytes).unwrap();
        let body = refuse(&path).await;
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains(needle), "{body}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{needle}: modified");
    }
}
