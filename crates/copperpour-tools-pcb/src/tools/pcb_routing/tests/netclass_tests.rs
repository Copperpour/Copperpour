//! Netclasses live in `<project>.kicad_pro` since KiCad 7, not the board.
//! The old handlers inserted a `(netclass …)` node into the `.kicad_pcb` —
//! as a direct child of `(kicad_pcb` on any modern board, a token pcbnew's
//! parser rejects outright, so the board no longer loaded (#190).
use super::super::tools;
use super::*;
use crate::mcp::handler::McpHandler;
use crate::router::ToolRouter;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_boards;
use crate::tools::ServerConfig;
use std::sync::Arc;

fn test_ctx() -> ToolContext {
    ctx_talking_to("")
}

fn ctx_talking_to(address: &str) -> ToolContext {
    ToolContext::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: address.to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    )
}

const BOARD: &str = "(kicad_pcb\n\t(version 20250610)\n\t(generator \"pcbnew\")\n)\n";

/// A board plus, optionally, the sibling `.kicad_pro` KiCad writes.
fn fixture(with_project: bool) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("demo.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    if with_project {
        std::fs::write(
            dir.path().join("demo.kicad_pro"),
            serde_json::to_string_pretty(&json!({
                "board": { "design_settings": {} },
                "meta": { "filename": "demo.kicad_pro", "version": 3 }
            }))
            .unwrap(),
        )
        .unwrap();
    }
    (dir, board)
}

fn text_of(r: &CallToolResult) -> String {
    match r.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    }
}

fn project_json(board: &std::path::Path) -> serde_json::Value {
    let pro = board.with_extension("kicad_pro");
    serde_json::from_str(&std::fs::read_to_string(pro).unwrap()).unwrap()
}

async fn create(board: &std::path::Path, args: serde_json::Value) -> CallToolResult {
    let mut args = args;
    args["board"] = json!(board.to_str().unwrap());
    handle_create_netclass(&args, &test_ctx()).await.unwrap()
}

async fn assign(board: &std::path::Path, net: &str, class: &str) -> CallToolResult {
    handle_assign_net_to_class(
        &json!({ "board": board.to_str().unwrap(), "net_name": net, "netclass": class }),
        &test_ctx(),
    )
    .await
    .unwrap()
}

async fn served_handler() -> McpHandler {
    crate::test_handler(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds")
}

/// A `tools/call` the way a client makes it, so the advertised schema is
/// enforced before the handler runs.
async fn served(
    handler: &McpHandler,
    tool: &str,
    board: &std::path::Path,
    args: serde_json::Value,
) -> CallToolResult {
    let mut arguments = args;
    arguments["board"] = json!(board.to_str().unwrap());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    assert!(response.error.is_none(), "tool errors are MCP results");
    serde_json::from_value(response.result.expect("a result"))
        .expect("result uses the advertised MCP shape")
}

/// The board file is data KiCad refuses if a netclass node lands in it;
/// the class must go into the project file and the board must not change
/// by a single byte.
#[tokio::test]
async fn create_netclass_writes_the_project_file_and_leaves_the_board_alone() {
    let (_dir, board) = fixture(true);
    let result = create(
        &board,
        json!({ "name": "HV", "clearance": 0.5, "trace_width": 0.3 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);

    let pro = project_json(&board);
    let classes = pro["net_settings"]["classes"].as_array().unwrap();
    let hv = classes
        .iter()
        .find(|c| c["name"] == "HV")
        .expect("HV class in net_settings.classes");
    assert_eq!(hv["clearance"], json!(0.5));
    assert_eq!(hv["track_width"], json!(0.3));
    assert_eq!(hv["via_diameter"], json!(0.8));
    assert_eq!(hv["via_drill"], json!(0.4));
    // The existing project content survives the edit.
    assert_eq!(pro["meta"]["filename"], json!("demo.kicad_pro"));
}

/// #326: a Default written with only the four PCB fields leaves KiCad's
/// schematic side resolved from nothing — Eeschema silently refuses to
/// place a junction anywhere in the project. KiCad replaces its own seeded
/// default with whatever the file holds and backfills nothing into it, so
/// the file must carry the whole class.
#[tokio::test]
async fn create_netclass_writes_the_default_class_complete() {
    let (_dir, board) = fixture(true);
    let result = create(&board, json!({ "name": "Default" })).await;
    assert!(!result.is_error, "{}", text_of(&result));

    let pro = project_json(&board);
    let default = pro["net_settings"]["classes"][0].clone();
    assert_eq!(default["wire_width"], json!(6), "{default}");
    assert_eq!(default["bus_width"], json!(12), "{default}");
    assert_eq!(default["line_style"], json!(0), "{default}");
    // KiCad's own values, not this tool's schema defaults: a written
    // Default replaces the seeded one, so anything else silently re-specs
    // the board's routing rules.
    assert_eq!(default["track_width"], json!(0.2), "{default}");
    assert_eq!(default["via_diameter"], json!(0.6), "{default}");
    assert_eq!(default["via_drill"], json!(0.3), "{default}");
    assert_eq!(default["diff_pair_width"], json!(0.2), "{default}");
    assert_eq!(default["diff_pair_gap"], json!(0.25), "{default}");
    assert_eq!(default["diff_pair_via_gap"], json!(0.25), "{default}");
    assert_eq!(default["priority"], json!(i32::MAX), "{default}");
    for key in ["schematic_color", "pcb_color", "tuning_profile"] {
        assert!(default.get(key).is_some(), "{key} missing from {default}");
    }
}

/// The caller still wins over KiCad's values on the Default.
#[tokio::test]
async fn create_netclass_lets_the_caller_override_the_default_class() {
    let (_dir, board) = fixture(true);
    create(
        &board,
        json!({ "name": "Default", "trace_width": 0.35, "diff_pair_gap": 0.18 }),
    )
    .await;

    let default = project_json(&board)["net_settings"]["classes"][0].clone();
    assert_eq!(default["track_width"], json!(0.35), "{default}");
    assert_eq!(default["diff_pair_gap"], json!(0.18), "{default}");
    assert_eq!(default["diff_pair_width"], json!(0.2), "{default}");
    assert_eq!(default["wire_width"], json!(6), "{default}");
}

/// The repair path. A project written by an older Konnect already holds a
/// four-field Default, and KiCad cannot recover it: `addMissingDefaults`
/// fills other classes *from* the Default, never the Default itself. So
/// the update path fills what is absent — and nothing else, or this
/// reintroduces #220.
#[tokio::test]
async fn create_netclass_backfills_an_incomplete_default_without_touching_set_values() {
    let (_dir, board) = fixture(true);
    let pro_path = board.with_extension("kicad_pro");
    let mut pro = project_json(&board);
    pro["net_settings"] = json!({
        "classes": [{
            "name": "Default", "priority": 0,
            "clearance": 1.5, "track_width": 0.25,
            "via_drill": 0.4, "via_diameter": 0.8,
            "diff_pair_gap": 0.3
        }],
        "meta": { "version": 5 },
        "netclass_patterns": []
    });
    std::fs::write(&pro_path, serde_json::to_string_pretty(&pro).unwrap()).unwrap();

    let result = create(&board, json!({ "name": "Default" })).await;
    assert!(!result.is_error, "{}", text_of(&result));

    let default = project_json(&board)["net_settings"]["classes"][0].clone();
    assert_eq!(default["wire_width"], json!(6), "{default}");
    assert_eq!(default["bus_width"], json!(12), "{default}");
    // Everything the file already stated survives, priority included:
    // absent is repaired, present is left alone.
    assert_eq!(default["clearance"], json!(1.5), "{default}");
    assert_eq!(default["track_width"], json!(0.25), "{default}");
    assert_eq!(default["diff_pair_gap"], json!(0.3), "{default}");
    assert_eq!(default["diff_pair_width"], json!(0.2), "{default}");
    assert_eq!(default["priority"], json!(0), "{default}");

    let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    let note = echoed["note"].as_str().unwrap_or_default();
    assert!(note.contains("wire_width"), "{note}");
    assert!(note.contains("diff_pair_via_gap"), "{note}");
    assert!(!note.contains("clearance"), "{note}");
    assert!(!note.contains("diff_pair_gap"), "{note}");
}

/// Only the Default carries the completeness requirement. A named class
/// that omits a field inherits it, so writing the full set here would
/// sever that inheritance and freeze the class against later edits to the
/// Default.
#[tokio::test]
async fn create_netclass_leaves_a_named_class_sparse() {
    let (_dir, board) = fixture(true);
    let result = create(&board, json!({ "name": "HV", "clearance": 0.5 })).await;

    let hv = project_json(&board)["net_settings"]["classes"][0].clone();
    assert!(hv.get("wire_width").is_none(), "{hv}");
    // The reply reports the class as stored: null where it sets nothing.
    let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    for key in ["diff_pair_width", "diff_pair_gap", "diff_pair_via_gap"] {
        assert!(hv.get(key).is_none(), "{key}: {hv}");
        assert!(
            echoed.get(key).is_some_and(|v| v.is_null()),
            "{key}: {echoed}"
        );
    }
    // KiCad's constructor gives every non-default class -1.
    assert_eq!(hv["priority"], json!(-1), "{hv}");
}

/// A project with no Default in its file keeps the one KiCad seeds at
/// construction, which is complete. Inventing a Default alongside a named
/// class would replace that healthy class with this tool's idea of it —
/// the same failure as #326, wearing a different hat.
#[tokio::test]
async fn create_netclass_does_not_invent_a_default_alongside_a_named_class() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;

    let classes = project_json(&board)["net_settings"]["classes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(classes.len(), 1, "{classes:?}");
    assert_eq!(classes[0]["name"], json!("HV"), "{classes:?}");
}

/// The name is what makes a class the default, not its place in the array:
/// `SetName` sets `m_isDefault` on an exact match and the loader branches
/// on that alone. A sparse class sitting at index 0 is ordinary.
#[tokio::test]
async fn create_netclass_treats_the_default_by_name_not_by_position() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;
    create(&board, json!({ "name": "Default" })).await;

    let classes = project_json(&board)["net_settings"]["classes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(classes[0]["name"], json!("HV"), "{classes:?}");
    assert!(classes[0].get("wire_width").is_none(), "{classes:?}");
    assert_eq!(classes[1]["name"], json!("Default"), "{classes:?}");
    assert_eq!(classes[1]["wire_width"], json!(6), "{classes:?}");
}

/// No project file means nowhere KiCad would ever read the class from;
/// inventing one risks orphan settings, so the tool refuses instead.
#[tokio::test]
async fn create_netclass_without_a_project_file_refuses_and_writes_nothing() {
    let (dir, board) = fixture(false);
    let result = create(&board, json!({ "name": "HV" })).await;
    assert!(result.is_error, "{}", text_of(&result));
    assert!(
        text_of(&result).contains("kicad_pro"),
        "{}",
        text_of(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    assert!(!dir.path().join("demo.kicad_pro").exists());
}

/// Same name twice updates in place — KiCad keys classes by name and two
/// entries with one name is undefined behaviour in its dialog.
#[tokio::test]
async fn create_netclass_updates_an_existing_class_in_place() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV", "clearance": 0.3 })).await;
    let second = create(&board, json!({ "name": "HV", "clearance": 0.6 })).await;
    assert!(!second.is_error, "{}", text_of(&second));

    let pro = project_json(&board);
    let classes = pro["net_settings"]["classes"].as_array().unwrap();
    assert_eq!(
        classes.iter().filter(|c| c["name"] == "HV").count(),
        1,
        "{classes:?}"
    );
    assert_eq!(classes[0]["clearance"], json!(0.6));
}

/// Re-running the tool is how a caller adjusts one setting of a class it
/// already tuned. Every argument carries a schema default, so applying
/// those defaults on an update silently reset the three settings the
/// caller did not name — the clearance a board was routed to, gone on a
/// call that only meant to widen a track.
#[tokio::test]
async fn create_netclass_leaves_settings_the_caller_did_not_name_alone() {
    let (_dir, board) = fixture(true);
    create(
        &board,
        json!({ "name": "HV", "clearance": 1.5, "trace_width": 0.5,
                    "via_drill": 0.45, "via_diameter": 0.85 }),
    )
    .await;
    let second = create(&board, json!({ "name": "HV", "trace_width": 0.9 })).await;
    assert!(!second.is_error, "{}", text_of(&second));

    let pro = project_json(&board);
    let hv = pro["net_settings"]["classes"][0].clone();
    assert_eq!(hv["track_width"], json!(0.9), "the named value changes");
    assert_eq!(hv["clearance"], json!(1.5), "{hv}");
    assert_eq!(hv["via_drill"], json!(0.45), "{hv}");
    assert_eq!(hv["via_diameter"], json!(0.85), "{hv}");

    // The result echoes the stored class, not the one argument passed.
    let echoed: serde_json::Value = serde_json::from_str(&text_of(&second)).unwrap();
    assert_eq!(echoed["clearance"], json!(1.5));
    assert_eq!(echoed["trace_width"], json!(0.9));
}

/// With the defaults gone from the update path, a call that names no value
/// decides nothing — so it must not write. `write_project_if_unchanged`
/// re-serialises the whole document rather than patching it, so saving
/// anyway rewrites every line of the project file for a call that is, in
/// effect, a read.
#[tokio::test]
async fn a_call_that_changes_nothing_leaves_the_project_file_untouched() {
    let (_dir, board) = fixture(true);
    let held = json!({ "name": "HV", "clearance": 1.5, "diff_pair_gap": 0.15 });
    create(&board, held.clone()).await;

    // Re-written by hand in a shape the serialiser would not produce, so
    // any save at all is visible in the bytes.
    let pro = board.with_extension("kicad_pro");
    let compact = serde_json::to_string(
        &serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&pro).unwrap())
            .unwrap(),
    )
    .unwrap();
    std::fs::write(&pro, &compact).unwrap();

    // Naming no value at all: a read.
    let result = create(&board, json!({ "name": "HV" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(std::fs::read_to_string(&pro).unwrap(), compact);
    // It still reports what the class holds.
    let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(echoed["clearance"], json!(1.5));
    assert_eq!(echoed["updated_existing"], json!(true));

    // Naming the values it already holds: also nothing to decide.
    create(&board, held).await;
    assert_eq!(std::fs::read_to_string(&pro).unwrap(), compact);

    // A real change still writes.
    create(&board, json!({ "name": "HV", "clearance": 0.9 })).await;
    assert_ne!(std::fs::read_to_string(&pro).unwrap(), compact);
}

/// A new class still gets the documented defaults for whatever the caller
/// leaves out — the fix above must not turn creation into a partial class.
#[tokio::test]
async fn a_new_class_is_still_created_with_the_documented_defaults() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;

    let hv = project_json(&board)["net_settings"]["classes"][0].clone();
    assert_eq!(hv["clearance"], json!(0.2), "{hv}");
    assert_eq!(hv["track_width"], json!(0.25), "{hv}");
    assert_eq!(hv["via_drill"], json!(0.4), "{hv}");
    assert_eq!(hv["via_diameter"], json!(0.8), "{hv}");
}

/// #777: the differential-pair settings KiCad keeps per class are written
/// as given, and the reply reports the stored class.
#[tokio::test]
async fn create_netclass_writes_the_differential_pair_settings_it_is_given() {
    let (_dir, board) = fixture(true);
    let result = create(
        &board,
        json!({ "name": "USB", "diff_pair_width": 0.18, "diff_pair_gap": 0.15,
                    "diff_pair_via_gap": 0.3 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);

    let usb = project_json(&board)["net_settings"]["classes"][0].clone();
    assert_eq!(usb["diff_pair_width"], json!(0.18), "{usb}");
    assert_eq!(usb["diff_pair_gap"], json!(0.15), "{usb}");
    assert_eq!(usb["diff_pair_via_gap"], json!(0.3), "{usb}");
    let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(echoed["diff_pair_width"], json!(0.18), "{echoed}");
    assert_eq!(echoed["diff_pair_gap"], json!(0.15), "{echoed}");
    assert_eq!(echoed["diff_pair_via_gap"], json!(0.3), "{echoed}");
}

/// Updating one differential-pair setting leaves every other setting the
/// class holds alone, and the reply reports the class as stored.
#[tokio::test]
async fn create_netclass_updates_one_differential_pair_setting_alone() {
    let (_dir, board) = fixture(true);
    create(
        &board,
        json!({ "name": "USB", "clearance": 0.15, "diff_pair_width": 0.18,
                    "diff_pair_gap": 0.15, "diff_pair_via_gap": 0.3 }),
    )
    .await;
    let second = create(&board, json!({ "name": "USB", "diff_pair_gap": 0.12 })).await;
    assert!(!second.is_error, "{}", text_of(&second));

    let usb = project_json(&board)["net_settings"]["classes"][0].clone();
    assert_eq!(usb["diff_pair_gap"], json!(0.12), "the named value changes");
    assert_eq!(usb["diff_pair_width"], json!(0.18), "{usb}");
    assert_eq!(usb["diff_pair_via_gap"], json!(0.3), "{usb}");
    assert_eq!(usb["clearance"], json!(0.15), "{usb}");
    let echoed: serde_json::Value = serde_json::from_str(&text_of(&second)).unwrap();
    assert_eq!(echoed["diff_pair_width"], json!(0.18), "{echoed}");
    assert_eq!(echoed["diff_pair_gap"], json!(0.12), "{echoed}");
}

/// Every setting `create_netclass` writes, `get_netclasses` reads back as
/// the class's own: a row missing from the shared mapping is neither
/// written nor reported.
#[tokio::test]
async fn every_setting_create_netclass_writes_reads_back_as_its_own() {
    let (_dir, board) = fixture_with_nets(&["USB_P"]);
    let written = json!({
        "clearance": 0.11, "trace_width": 0.12, "via_drill": 0.13, "via_diameter": 0.14,
        "diff_pair_width": 0.15, "diff_pair_gap": 0.16, "diff_pair_via_gap": 0.17
    });
    let mut args = written.clone();
    args["name"] = json!("USB");
    create(&board, args).await;

    let body = get_classes(&board).await;
    let usb = body["netclasses"][0].clone();
    for (arg, value) in written.as_object().unwrap() {
        assert_eq!(&usb[arg], value, "{arg}: {usb}");
    }
    assert_eq!(usb["inherits"], json!([]), "{usb}");
}

/// The advertised schema types each differential-pair setting a number
/// above zero, so a served call breaking either is refused by name before
/// the handler runs, and nothing is written. A direct call meets the same
/// bound in the handler, before the guard as every argument error is: with
/// KiCad holding the board, a valid value meets the guard and zero still
/// meets the bound.
#[tokio::test]
async fn differential_pair_settings_out_of_bounds_are_refused_by_name() {
    let (_dir, board) = fixture(true);
    let pro = board.with_extension("kicad_pro");
    let before = std::fs::read_to_string(&pro).unwrap();
    let def = tools()
        .into_iter()
        .find(|tool| tool.name == "create_netclass")
        .expect("create_netclass is registered");
    let handler = served_handler().await;

    for field in ["diff_pair_width", "diff_pair_gap", "diff_pair_via_gap"] {
        let call = |value: serde_json::Value| {
            let mut args = json!({ "board": "/b.kicad_pcb", "name": "USB" });
            args[field] = value;
            args
        };
        assert!(def.input_validator.is_valid(&call(json!(0.2))), "{field}");
        for value in [json!(0), json!(-0.1), json!("0.2"), json!(null)] {
            assert!(
                !def.input_validator.is_valid(&call(value.clone())),
                "the schema accepts {field} {value}"
            );
            let mut args = json!({ "name": "USB" });
            args[field] = value.clone();
            let result = served(&handler, "create_netclass", &board, args).await;
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("invalid_argument"),
                "{field} / {value}"
            );
            let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
            assert_eq!(body["error"]["field"], json!(field), "{field} / {value}");
        }
        let kicad = spawn_kicad_holding_boards(&[&board], |_| None);
        let held = ctx_talking_to(kicad.address());
        let guarded = handle_create_netclass(
            &json!({ "board": board.to_str().unwrap(), "name": "USB", field: 0.2 }),
            &held,
        )
        .await
        .unwrap();
        assert!(
            text_of(&guarded).contains("holds this board open"),
            "the mock KiCad holds the board: {}",
            text_of(&guarded)
        );
        let direct = handle_create_netclass(
            &json!({ "board": board.to_str().unwrap(), "name": "USB", field: 0 }),
            &held,
        )
        .await
        .unwrap();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&direct).as_deref(),
            Some("invalid_argument"),
            "a direct call with {field} 0, KiCad holding the board: {}",
            text_of(&direct)
        );
    }
    assert_eq!(std::fs::read_to_string(&pro).unwrap(), before);
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

/// Served and refused by name, naming the value the class would have
/// held: an expected refusal, so no issue report, and the project file is
/// left as it was.
#[cfg(feature = "issue-reporting")]
async fn assert_dimension_refused(board: &Path, args: serde_json::Value, field: &str, says: &str) {
    let pro = board.with_extension("kicad_pro");
    let before = std::fs::read_to_string(&pro).unwrap();
    let handler = served_handler().await;
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

    let result = served(&handler, "create_netclass", board, args).await;
    assert!(result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
    assert_eq!(body["error"]["field"], json!(field), "{body}");
    assert!(text_of(&result).contains(says), "{body}");
    assert!(reporter.list_pending().is_empty());
    assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(std::fs::read_to_string(&pro).unwrap(), before);
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn create_netclass_refuses_a_zero_track_width() {
    let (_dir, board) = fixture(true);
    let args = json!({ "name": "HV", "trace_width": 0 });
    assert_dimension_refused(&board, args, "trace_width", "track width of 0 mm").await;
}

#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn create_netclass_refuses_a_negative_clearance() {
    let (_dir, board) = fixture(true);
    let args = json!({ "name": "HV", "clearance": -0.1 });
    assert_dimension_refused(&board, args, "clearance", "clearance of -0.1 mm").await;
}

/// #1318's call: a drill alone, so a new class's 0.8 mm via applies.
#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn create_netclass_refuses_a_drill_the_default_via_cannot_hold() {
    let (_dir, board) = fixture(true);
    let args = json!({ "name": "HV", "via_drill": 1.0 });
    assert_dimension_refused(&board, args, "via_drill", "1 mm via drill in a 0.8 mm via").await;
}

/// An update keeps the drill the class holds, so a via shrunk onto it is
/// refused.
#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn create_netclass_refuses_a_via_shrunk_onto_the_drill_it_keeps() {
    let (_dir, board) = fixture(true);
    create(
        &board,
        json!({ "name": "HV", "via_drill": 0.3, "via_diameter": 0.6 }),
    )
    .await;
    let args = json!({ "name": "HV", "via_diameter": 0.3 });
    assert_dimension_refused(
        &board,
        args,
        "via_drill",
        "0.3 mm via drill in a 0.3 mm via",
    )
    .await;
}

/// A class saved without a via diameter takes the Default's. The drill is
/// checked against it, and the inherited value stays out of the class.
#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn create_netclass_checks_a_drill_against_the_inherited_via() {
    let (_dir, board) = fixture(true);
    let pro = board.with_extension("kicad_pro");
    let mut project = project_json(&board);
    project["net_settings"] = json!({
        "classes": [
            { "name": "Default", "via_diameter": 0.5, "via_drill": 0.25 },
            { "name": "HV", "priority": -1, "via_drill": 0.3 }
        ],
        "meta": { "version": 5 },
        "netclass_patterns": []
    });
    std::fs::write(&pro, serde_json::to_string_pretty(&project).unwrap()).unwrap();

    let args = json!({ "name": "HV", "via_drill": 0.5 });
    assert_dimension_refused(
        &board,
        args,
        "via_drill",
        "0.5 mm via drill in a 0.5 mm via",
    )
    .await;

    let accepted = create(&board, json!({ "name": "HV", "via_drill": 0.4 })).await;
    assert!(!accepted.is_error, "{}", text_of(&accepted));
    let hv = project_json(&board)["net_settings"]["classes"][1].clone();
    assert_eq!(hv["via_drill"], json!(0.4), "{hv}");
    assert!(hv.get("via_diameter").is_none(), "{hv}");
}

/// A project file that is not JSON is refused by every tool, and one whose
/// net settings are not the shape KiCad writes is refused by the writers.
/// Neither file changes.
#[tokio::test]
async fn a_malformed_project_file_is_refused_and_left_alone() {
    let (_dir, board) = fixture(true);
    let pro = board.with_extension("kicad_pro");
    let handler = served_handler().await;
    let write = (
        "create_netclass",
        json!({ "name": "USB", "diff_pair_gap": 0.15 }),
    );
    let read = ("get_netclasses", json!({}));
    let delete_class = ("delete_netclass", json!({ "name": "USB" }));
    let delete_pattern = ("delete_netclass", json!({ "pattern": "USB_DP" }));
    for (text, reason, calls) in [
        (
            "{ \"net_settings\": ",
            "is not valid JSON",
            vec![write.clone(), read, delete_class.clone()],
        ),
        (
            "{ \"net_settings\": [] }",
            "net_settings is not an object",
            vec![write, delete_class.clone()],
        ),
        (
            "{ \"net_settings\": { \"classes\": {} } }",
            "net_settings.classes is not an array",
            vec![delete_class],
        ),
        (
            "{ \"net_settings\": { \"netclass_patterns\": {} } }",
            "net_settings.netclass_patterns is not an array",
            vec![delete_pattern],
        ),
    ] {
        std::fs::write(&pro, text).unwrap();
        for (tool, args) in calls {
            let result = served(&handler, tool, &board, args).await;
            assert!(result.is_error, "{tool} on {text:?}: {}", text_of(&result));
            assert!(text_of(&result).contains(reason), "{}", text_of(&result));
            assert_eq!(std::fs::read_to_string(&pro).unwrap(), text, "{tool}");
        }
    }
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

/// The project KiCad wrote in `netclass_diff_pair_kicad10.README.md`: its
/// own Default, `USB` setting all three differential-pair values and
/// `Power` setting none.
fn kicad_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour-core/tests/fixtures");
    for file in [
        "netclass_diff_pair_kicad10.kicad_pro",
        "netclass_diff_pair_kicad10.kicad_pcb",
    ] {
        std::fs::copy(fixtures.join(file), dir.path().join(file))
            .expect("the fixture is committed beside the tests");
    }
    let board = dir.path().join("netclass_diff_pair_kicad10.kicad_pcb");
    (dir, board)
}

/// On a project KiCad wrote, a class's own differential-pair values read
/// as its own, and one setting none reads the Default's width and gap,
/// named in `inherits`, and no via gap.
#[tokio::test]
async fn a_kicad_written_project_reads_explicit_and_inherited_differential_pair_settings() {
    let (_dir, board) = kicad_fixture();
    let body = get_classes(&board).await;
    let class = |name: &str| {
        body["netclasses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()
            .clone()
    };

    let usb = class("USB");
    assert_eq!(usb["diff_pair_width"], json!(0.18), "{usb}");
    assert_eq!(usb["diff_pair_gap"], json!(0.15), "{usb}");
    assert_eq!(usb["diff_pair_via_gap"], json!(0.3), "{usb}");
    assert_eq!(usb["inherits"], json!([]), "{usb}");

    let power = class("Power");
    assert_eq!(power["diff_pair_width"], json!(0.2), "{power}");
    assert_eq!(power["diff_pair_gap"], json!(0.25), "{power}");
    assert!(power["diff_pair_via_gap"].is_null(), "{power}");
    assert_eq!(
        power["inherits"],
        json!(["diff_pair_width", "diff_pair_gap"]),
        "{power}"
    );

    assert_eq!(class("Default")["missing_fields"], json!([]));
}

/// Changing one value of a project KiCad wrote changes that value and
/// nothing else: every other setting, class and pattern is as KiCad left
/// it, and the board keeps its bytes.
#[tokio::test]
async fn updating_a_kicad_written_project_changes_only_the_value_named() {
    let (_dir, board) = kicad_fixture();
    let before = project_json(&board);
    let board_bytes = std::fs::read(&board).unwrap();

    let handler = served_handler().await;
    let result = served(
        &handler,
        "create_netclass",
        &board,
        json!({ "name": "USB", "diff_pair_gap": 0.12 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));

    let mut after = project_json(&board);
    let usb = after["net_settings"]["classes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|c| c["name"] == "USB")
        .unwrap();
    assert_eq!(usb["diff_pair_gap"], json!(0.12), "{usb}");
    usb["diff_pair_gap"] = json!(0.15);
    assert_eq!(after, before);
    assert_eq!(std::fs::read(&board).unwrap(), board_bytes);
}

/// Membership is a netclass_patterns entry keyed by the exact net name.
#[tokio::test]
async fn assign_net_adds_a_pattern_once_and_can_move_it() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;
    create(&board, json!({ "name": "LV" })).await;

    let first = assign(&board, "GND", "HV").await;
    assert!(!first.is_error, "{}", text_of(&first));
    let pro = project_json(&board);
    let patterns = pro["net_settings"]["netclass_patterns"].as_array().unwrap();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0]["netclass"], json!("HV"));
    assert_eq!(patterns[0]["pattern"], json!("GND"));

    // Idempotent.
    let again = assign(&board, "GND", "HV").await;
    let body: serde_json::Value = serde_json::from_str(&text_of(&again)).unwrap();
    assert_eq!(body["already_assigned"], json!(true));
    let pro = project_json(&board);
    assert_eq!(
        pro["net_settings"]["netclass_patterns"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Reassigning moves the one entry rather than adding a second.
    let moved = assign(&board, "GND", "LV").await;
    let body: serde_json::Value = serde_json::from_str(&text_of(&moved)).unwrap();
    assert_eq!(body["previous_class"], json!("HV"), "{body}");
    let pro = project_json(&board);
    let patterns = pro["net_settings"]["netclass_patterns"].as_array().unwrap();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0]["netclass"], json!("LV"));

    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

/// A board whose nets are named the way KiCad 10 writes them: in place, on
/// the items themselves, with no top-level net table anywhere.
///
/// This shape is the whole point of the fixture. A board carrying the
/// pre-10 `(net 1 "GND")` table would pass even a collector that only
/// scans direct children of `(kicad_pcb …)` — and that collector reports
/// zero nets on every board KiCad 10 saves.
fn fixture_with_nets(nets: &[&str]) -> (tempfile::TempDir, std::path::PathBuf) {
    let (dir, board) = fixture(true);
    let mut text = String::from("(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n");
    text.push_str("\t(footprint \"R_0402\"\n\t\t(layer \"F.Cu\")\n");
    for (i, n) in nets.iter().enumerate() {
        text.push_str(&format!(
            "\t\t(pad \"{}\" smd roundrect\n\t\t\t(at {} 0)\n\t\t\t(net \"{}\")\n\t\t)\n",
            i + 1,
            i,
            n
        ));
    }
    text.push_str("\t)\n");
    // The same nets appear again on copper — KiCad repeats the reference on
    // every item, and a collector that counts occurrences over-reports.
    for n in nets {
        text.push_str(&format!(
            "\t(segment (start 0 0) (end 1 0) (width 0.2) (layer \"F.Cu\") (net \"{n}\"))\n"
        ));
    }
    text.push_str(")\n");
    std::fs::write(&board, text).unwrap();
    (dir, board)
}

async fn get_classes(board: &std::path::Path) -> serde_json::Value {
    let result = handle_get_netclasses(&json!({ "board": board.to_str().unwrap() }), &test_ctx())
        .await
        .unwrap();
    assert!(!result.is_error, "{}", text_of(&result));
    serde_json::from_str(&text_of(&result)).unwrap()
}

#[test]
fn wildcards_match_the_way_kicad_documents_them() {
    // An exact pattern — what assign_net_to_class writes.
    assert!(wildcard_matches("GND", "GND"));
    assert!(!wildcard_matches("GND", "GNDA"));
    // `*` spans any run, including none.
    assert!(wildcard_matches("HV_*", "HV_IN"));
    assert!(wildcard_matches("HV_*", "HV_"));
    assert!(!wildcard_matches("HV_*", "LV_IN"));
    assert!(wildcard_matches("*", "anything"));
    assert!(wildcard_matches("/Power/*", "/Power/VBUS"));
    // `?` is exactly one character.
    assert!(wildcard_matches("D?", "D0"));
    assert!(!wildcard_matches("D?", "D"));
    assert!(!wildcard_matches("D?", "D12"));
    // Backtracking: the first `*` must give characters back.
    assert!(wildcard_matches("*_P", "USB_D_P"));
    assert!(!wildcard_matches("*_P", "USB_D_N"));
    // A run of stars must not blow up or mis-answer.
    assert!(wildcard_matches("**a**", "xxaxx"));
}

/// The read path is the whole point of #222: what a class holds must be
/// visible before create_netclass overwrites part of it.
#[tokio::test]
async fn get_netclasses_reports_settings_patterns_and_matching_nets() {
    let (_dir, board) = fixture_with_nets(&["GND", "HV_IN", "HV_OUT"]);
    create(&board, json!({ "name": "HV", "clearance": 0.5 })).await;
    assign(&board, "GND", "HV").await;

    let body = get_classes(&board).await;
    assert_eq!(body["count"], json!(1));
    let hv = &body["netclasses"][0];
    assert_eq!(hv["name"], json!("HV"));
    assert_eq!(hv["clearance"], json!(0.5));
    // Values the caller never named are reported from the file, not echoed
    // back from the arguments — the gap that made #220 unreviewable.
    assert_eq!(hv["trace_width"], json!(0.25));
    assert_eq!(hv["patterns"], json!(["GND"]));
    assert_eq!(hv["matched_nets"], json!(["GND"]));
    assert_eq!(hv["is_default"], json!(false));
    // Each net is named on a pad *and* on a segment; they are one net each.
    assert_eq!(body["nets_on_board"], json!(3));
}

/// The regression this tool would otherwise ship with: KiCad 10 writes no
/// top-level net table, so reading nets as direct children of
/// `(kicad_pcb …)` finds nothing and every pattern silently matches
/// nothing — a plausible-looking empty answer on every current board.
#[tokio::test]
async fn nets_named_in_place_are_found_on_a_kicad_10_board() {
    let (_dir, board) = fixture_with_nets(&["GND", "HV_IN"]);
    // No net table at all, the way KiCad 10 saves.
    let text = std::fs::read_to_string(&board).unwrap();
    let tree = copperpour_sexp::parse_sexp(&text).unwrap();
    assert_eq!(
        tree.find_all("net").len(),
        0,
        "fixture must not carry a top-level net table"
    );

    create(&board, json!({ "name": "HV" })).await;
    assign(&board, "HV_IN", "HV").await;

    let body = get_classes(&board).await;
    assert_eq!(body["nets_on_board"], json!(2));
    assert_eq!(body["netclasses"][0]["matched_nets"], json!(["HV_IN"]));
}

/// The pre-10 shape must keep working: there the name follows a numeric id,
/// and the same net is repeated as a bare `(net 1)` on every item.
#[tokio::test]
async fn the_pre_kicad_10_net_table_still_resolves() {
    let (_dir, board) = fixture(true);
    std::fs::write(
        &board,
        "(kicad_pcb\n\t(version 20250610)\n\t(generator \"pcbnew\")\n\
             \t(net 0 \"\")\n\t(net 1 \"GND\")\n\t(net 2 \"HV_IN\")\n\
             \t(segment (start 0 0) (end 1 0) (net 1))\n)\n",
    )
    .unwrap();
    create(&board, json!({ "name": "HV" })).await;
    assign(&board, "HV_IN", "HV").await;

    let body = get_classes(&board).await;
    // Net 0 is the unconnected pseudo-net and is not a net a user has.
    assert_eq!(body["nets_on_board"], json!(2));
    assert_eq!(body["netclasses"][0]["matched_nets"], json!(["HV_IN"]));
}

/// A wildcard pattern is the case a per-net lookup cannot answer: one
/// class matches many nets, and nothing in the project file lists them.
#[tokio::test]
async fn a_wildcard_pattern_resolves_against_the_board_nets() {
    let (_dir, board) = fixture_with_nets(&["HV_IN", "HV_OUT", "GND"]);
    create(&board, json!({ "name": "HV" })).await;
    // assign_net_to_class only writes exact names, so write the wildcard
    // the way a user's KiCad dialog would.
    let pro = board.with_extension("kicad_pro");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
    settings["net_settings"]["netclass_patterns"] =
        json!([{ "pattern": "HV_*", "netclass": "HV" }]);
    std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    assert_eq!(
        body["netclasses"][0]["matched_nets"],
        json!(["HV_IN", "HV_OUT"])
    );
}

/// A net may sit in several classes at once — KiCad aggregates them by
/// priority. Reporting a single winning class per net would be a fiction.
#[tokio::test]
async fn one_net_can_belong_to_several_classes() {
    let (_dir, board) = fixture_with_nets(&["USB_DP"]);
    create(&board, json!({ "name": "HighSpeed" })).await;
    create(&board, json!({ "name": "Wide" })).await;
    let pro = board.with_extension("kicad_pro");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
    settings["net_settings"]["netclass_patterns"] = json!([
        { "pattern": "USB_*", "netclass": "HighSpeed" },
        { "pattern": "*_DP",  "netclass": "Wide" },
    ]);
    std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    for class in body["netclasses"].as_array().unwrap() {
        assert_eq!(
            class["matched_nets"],
            json!(["USB_DP"]),
            "both classes claim the net: {class}"
        );
    }
}

/// A key absent from a named class is inheritance, not an unset value:
/// KiCad fills it from the Default at load. Reporting the raw absence as
/// null told a caller a class had no clearance when it had the Default's,
/// which is exactly what this tool exists to prevent (#326).
#[tokio::test]
async fn get_netclasses_reports_inherited_settings_as_inherited() {
    let (_dir, board) = fixture(true);
    let pro_path = board.with_extension("kicad_pro");
    let mut settings = project_json(&board);
    settings["net_settings"] = json!({
        "classes": [
            { "name": "Default", "clearance": 0.3, "track_width": 0.2,
              "via_diameter": 0.6, "via_drill": 0.3, "wire_width": 6 },
            { "name": "HV", "clearance": 0.9 }
        ],
        "netclass_patterns": []
    });
    std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    let hv = body["netclasses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "HV")
        .unwrap()
        .clone();
    assert_eq!(hv["clearance"], json!(0.9), "its own value: {hv}");
    assert_eq!(hv["trace_width"], json!(0.2), "resolved from Default: {hv}");
    assert_eq!(
        hv["inherits"],
        json!(["trace_width", "via_drill", "via_diameter"]),
        "{hv}"
    );
}

/// The Default is the root of that inheritance and nothing backfills it,
/// so a key missing here is missing project-wide, with no ERC violation
/// and no visible error in KiCad. Naming it is the only way a caller finds
/// out before the junction dots stop working.
#[tokio::test]
async fn get_netclasses_names_what_an_incomplete_default_cannot_resolve() {
    let (_dir, board) = fixture(true);
    let pro_path = board.with_extension("kicad_pro");
    let mut settings = project_json(&board);
    settings["net_settings"] = json!({
        "classes": [{ "name": "Default", "clearance": 0.2, "track_width": 0.25,
                      "via_drill": 0.4, "via_diameter": 0.8 }],
        "netclass_patterns": []
    });
    std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    let default = body["netclasses"][0].clone();
    let missing = default["missing_fields"].as_array().unwrap();
    assert!(missing.contains(&json!("wire_width")), "{default}");
    assert!(!missing.contains(&json!("clearance")), "{default}");
    assert!(
        default["note"]
            .as_str()
            .unwrap_or_default()
            .contains("Default"),
        "{default}"
    );
}

/// #777: a class's own differential-pair value is reported as its own, and
/// one it omits as the Default's, named in `inherits` — except the via
/// gap, which KiCad never takes from the Default, so it is null.
#[tokio::test]
async fn get_netclasses_reports_differential_pair_settings_as_kicad_resolves_them() {
    let (_dir, board) = fixture(true);
    let pro_path = board.with_extension("kicad_pro");
    let mut settings = project_json(&board);
    let mut default = kicad_default_class();
    default["name"] = json!("Default");
    default["diff_pair_via_gap"] = json!(0.3);
    settings["net_settings"] = json!({
        "classes": [
            default,
            { "name": "USB", "priority": -1, "diff_pair_gap": 0.15 },
            { "name": "LVDS", "priority": -1, "diff_pair_via_gap": 0.35 }
        ],
        "netclass_patterns": []
    });
    std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    let class = |name: &str| {
        body["netclasses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()
            .clone()
    };
    let usb = class("USB");
    assert_eq!(usb["diff_pair_gap"], json!(0.15), "its own: {usb}");
    assert_eq!(usb["diff_pair_width"], json!(0.2), "the Default's: {usb}");
    assert!(usb["diff_pair_via_gap"].is_null(), "never inherited: {usb}");
    let inherits = usb["inherits"].as_array().unwrap();
    assert!(inherits.contains(&json!("diff_pair_width")), "{usb}");
    assert!(!inherits.contains(&json!("diff_pair_gap")), "{usb}");
    assert!(!inherits.contains(&json!("diff_pair_via_gap")), "{usb}");

    let lvds = class("LVDS");
    assert_eq!(lvds["diff_pair_via_gap"], json!(0.35), "its own: {lvds}");
    assert_eq!(lvds["diff_pair_gap"], json!(0.25), "the Default's: {lvds}");
    assert_eq!(
        lvds["inherits"],
        json!([
            "clearance",
            "trace_width",
            "via_drill",
            "via_diameter",
            "diff_pair_width",
            "diff_pair_gap"
        ]),
        "everything but its own via gap: {lvds}"
    );

    let default = class("Default");
    assert_eq!(default["diff_pair_via_gap"], json!(0.3), "{default}");
    assert_eq!(default["missing_fields"], json!([]), "{default}");
}

/// With the Default missing a differential-pair setting, nothing resolves
/// it: the Default names it missing and a class omitting it reports null,
/// not a value this tool made up.
#[tokio::test]
async fn an_unresolved_differential_pair_setting_is_named_missing_not_invented() {
    let (_dir, board) = fixture(true);
    let pro_path = board.with_extension("kicad_pro");
    let mut settings = project_json(&board);
    let mut default = kicad_default_class();
    default["name"] = json!("Default");
    default.as_object_mut().unwrap().remove("diff_pair_gap");
    settings["net_settings"] = json!({
        "classes": [default, { "name": "USB", "priority": -1 }],
        "netclass_patterns": []
    });
    std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    let default = body["netclasses"][0].clone();
    assert_eq!(
        default["missing_fields"],
        json!(["diff_pair_gap"]),
        "{default}"
    );
    let usb = body["netclasses"][1].clone();
    assert!(
        usb.get("diff_pair_gap").is_some_and(|v| v.is_null()),
        "reported, as null: {usb}"
    );
    assert!(
        !usb["inherits"]
            .as_array()
            .unwrap()
            .contains(&json!("diff_pair_gap")),
        "{usb}"
    );
}

/// A pattern naming a class that does not exist does nothing in KiCad and
/// is invisible in its dialog. It is exactly what a read tool is for.
#[tokio::test]
async fn a_pattern_naming_no_class_is_reported_as_an_orphan() {
    let (_dir, board) = fixture_with_nets(&["GND"]);
    create(&board, json!({ "name": "HV" })).await;
    let pro = board.with_extension("kicad_pro");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
    settings["net_settings"]["netclass_patterns"] =
        json!([{ "pattern": "GND", "netclass": "Vanished" }]);
    std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    assert_eq!(body["orphan_patterns"][0]["netclass"], json!("Vanished"));
    assert_eq!(body["netclasses"][0]["matched_nets"], json!([]));
}

/// A pattern whose class exists but fits no net governs nothing, and
/// KiCad's dialog shows it beside the ones that work. Subtracting
/// `matched_nets` from `patterns` by hand does not even say which pattern
/// is idle, so the tool names it — once, and never the orphan too.
#[tokio::test]
async fn a_pattern_fitting_no_net_is_reported_as_unmatched() {
    let (_dir, board) = fixture_with_nets(&["GND", "HV_IN"]);
    create(&board, json!({ "name": "HV" })).await;
    let pro = board.with_extension("kicad_pro");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
    settings["net_settings"]["netclass_patterns"] = json!([
        { "pattern": "HV_*", "netclass": "HV" },
        { "pattern": "LV_*", "netclass": "HV" },
        { "pattern": "GND",  "netclass": "Vanished" },
    ]);
    std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    assert_eq!(
        body["unmatched_patterns"],
        json!([{ "pattern": "LV_*", "netclass": "HV" }]),
        "{body}"
    );
    assert_eq!(body["orphan_patterns"][0]["netclass"], json!("Vanished"));
    assert_eq!(body["netclasses"][0]["matched_nets"], json!(["HV_IN"]));
    assert_eq!(body["sources"]["unmatched_patterns"], json!("derived"));
}

/// With no readable board there is no net to fit, and an empty list would
/// claim every pattern matched. The field is null, and `nets_source` says
/// why.
#[tokio::test]
async fn unmatched_patterns_is_unknown_without_a_readable_board() {
    let (_dir, board) = fixture_with_nets(&["GND"]);
    create(&board, json!({ "name": "HV" })).await;
    assign(&board, "GND", "HV").await;
    std::fs::write(&board, "(kicad_pcb (version 20260206").unwrap();

    let body = get_classes(&board).await;
    assert!(body["unmatched_patterns"].is_null(), "{body}");
    assert_eq!(body["sources"]["unmatched_patterns"], json!("unavailable"));
    assert_eq!(body["nets_on_board"], json!(0));
    assert!(
        body["nets_source"]
            .as_str()
            .unwrap_or_default()
            .contains("nets unavailable"),
        "{body}"
    );
}

/// Default is KiCad's fallback and its clearance explains DRC results no
/// explicit class accounts for, so it is reported and marked.
#[tokio::test]
async fn the_default_class_is_reported_and_marked() {
    let (_dir, board) = fixture_with_nets(&["GND"]);
    let pro = board.with_extension("kicad_pro");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
    settings["net_settings"] = json!({
        "classes": [{ "name": "Default", "clearance": 0.2, "track_width": 0.25,
                      "priority": i32::MAX }],
        "netclass_patterns": []
    });
    std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

    let body = get_classes(&board).await;
    assert_eq!(body["netclasses"][0]["is_default"], json!(true));
    assert_eq!(body["netclasses"][0]["priority"], json!(i32::MAX));
}

/// Reading must not write. The project file is byte-identical afterwards —
/// #220's second half was create_netclass rewriting it for a no-op call.
#[tokio::test]
async fn reading_leaves_both_files_untouched() {
    let (_dir, board) = fixture_with_nets(&["GND"]);
    create(&board, json!({ "name": "HV" })).await;
    let pro = board.with_extension("kicad_pro");
    let before_pro = std::fs::read_to_string(&pro).unwrap();
    let before_board = std::fs::read_to_string(&board).unwrap();

    get_classes(&board).await;

    assert_eq!(std::fs::read_to_string(&pro).unwrap(), before_pro);
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before_board);
}

/// Without a project file there are no netclasses to read, and the refusal
/// must say where they actually live.
#[tokio::test]
async fn reading_without_a_project_file_refuses_with_the_reason() {
    let (_dir, board) = fixture(false);
    let result = handle_get_netclasses(&json!({ "board": board.to_str().unwrap() }), &test_ctx())
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(
        text_of(&result).contains("kicad_pro"),
        "{}",
        text_of(&result)
    );
}

#[tokio::test]
async fn netclass_tools_report_missing_project_through_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("demo.kicad_pcb");
    let original = include_bytes!("../../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    std::fs::write(&board, original).unwrap();
    let project = board.with_extension("kicad_pro");
    let handler = served_handler().await;
    for (tool, args) in [
        ("create_netclass", json!({"name":"HV"})),
        ("get_netclasses", json!({"board_source":"saved"})),
        (
            "assign_net_to_class",
            json!({"net_name":"GND","netclass":"HV"}),
        ),
        ("delete_netclass", json!({"name":"HV"})),
    ] {
        let result = served(&handler, tool, &board, args).await;
        assert!(result.is_error, "{tool}");
        let text = text_of(&result);
        let body: serde_json::Value =
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{tool}: {text}"));
        assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
        let expected_path = copperpour_sexp::paths::display_path(&project);
        assert_eq!(body["error"]["path"], expected_path, "{tool}");
        assert_eq!(body["error"]["absolute_path"], expected_path, "{tool}");
        assert_eq!(
            body["message"],
            format!(
                "No project file at {} — net classes live in the .kicad_pro since KiCad 7, \
                 and a class written anywhere else is never read. Create the project \
                 (KiCad: File > Save a Copy, or place the board inside a project) and retry.",
                project.display()
            ),
            "{tool}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), original);
        assert!(!project.exists(), "{tool}");
    }
}

#[tokio::test]
async fn netclass_tools_report_stale_targets_through_dispatch() {
    let (_dir, board) = kicad_fixture();
    let original = std::fs::read(&board).unwrap();
    let project = board.with_extension("kicad_pro");
    let before = std::fs::read(&project).unwrap();
    let handler = served_handler().await;
    for (tool, args, target, message) in [
            (
                "assign_net_to_class",
                json!({"net_name":"GND","netclass":"NOPE"}),
                "netclass NOPE",
                format!("Netclass 'NOPE' not found in {} — available: Default, Power, USB. Create it with create_netclass.", project.display()),
            ),
            (
                "delete_netclass",
                json!({"name":"NOPE"}),
                "netclass NOPE",
                format!("Netclass 'NOPE' not found in {} — available: Default, Power, USB.", project.display()),
            ),
            (
                "delete_netclass",
                json!({"pattern":"VCC"}),
                "pattern VCC",
                format!("Pattern 'VCC' not found in {} — patterns: USB_DP.", project.display()),
            ),
            (
                "delete_netclass",
                json!({"pattern":"USB_DP","netclass":"Power"}),
                "pattern USB_DP on netclass Power",
                format!("Pattern 'USB_DP' is not assigned to 'Power' in {} — it is assigned to: USB.", project.display()),
            ),
        ] {
            let result = served(&handler, tool, &board, args).await;
            assert!(result.is_error, "{target}");
            let text = text_of(&result);
            let body: serde_json::Value =
                serde_json::from_str(&text).unwrap_or_else(|_| panic!("{tool}: {text}"));
            assert_eq!(body, json!({
                "message": message,
                "error":{"kind":"stale_target","target":target,"reason":message}
            }), "{tool}");
            assert_eq!(std::fs::read(&project).unwrap(), before, "{target}");
            assert_eq!(std::fs::read(&board).unwrap(), original, "{target}");
        }
}

#[tokio::test]
async fn assign_netclass_preserves_kind_for_unreadable_class_inventory() {
    let (_dir, board) = kicad_fixture();
    let original = std::fs::read(&board).unwrap();
    let project = board.with_extension("kicad_pro");
    let mut invalid_settings = project_json(&board);
    invalid_settings["net_settings"] = json!([]);
    let mut invalid_classes = project_json(&board);
    invalid_classes["net_settings"]["classes"] = json!({});
    let handler = served_handler().await;
    for (settings, kind) in [
        (json!([]), "handler_error"),
        (invalid_settings, "handler_error"),
        (invalid_classes, "handler_error"),
        (json!({}), "stale_target"),
        (json!({"net_settings":null}), "stale_target"),
        (json!({"net_settings":{"classes":null}}), "stale_target"),
    ] {
        let before = serde_json::to_vec(&settings).unwrap();
        std::fs::write(&project, &before).unwrap();
        let result = served(
            &handler,
            "assign_net_to_class",
            &board,
            json!({"net_name":"GND","netclass":"NOPE"}),
        )
        .await;
        assert!(result.is_error, "{settings}");
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], kind, "{settings}: {body}");
        let message = format!(
            "Netclass 'NOPE' not found in {} — available: (none). Create it with create_netclass.",
            project.display()
        );
        assert_eq!(body["message"], message);
        assert_eq!(body["error"]["reason"], message);
        if kind == "stale_target" {
            assert_eq!(body["error"]["target"], "netclass NOPE");
        }
        assert_eq!(std::fs::read(&project).unwrap(), before);
        assert_eq!(std::fs::read(&board).unwrap(), original);
    }
}

/// A project with no net_settings at all is a normal new project, not an
/// error — it simply has no classes yet.
#[tokio::test]
async fn a_project_without_net_settings_reads_as_empty() {
    let (_dir, board) = fixture_with_nets(&["GND"]);
    let body = get_classes(&board).await;
    assert_eq!(body["count"], json!(0));
    assert_eq!(body["netclasses"], json!([]));
    assert_eq!(body["nets_on_board"], json!(1));
}

/// Assigning to a class that doesn't exist names the ones that do.
#[tokio::test]
async fn assign_net_to_a_missing_class_errors_naming_the_available_ones() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;
    let result = assign(&board, "GND", "NOPE").await;
    assert!(result.is_error);
    let msg = text_of(&result);
    assert!(msg.contains("HV"), "{msg}");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

async fn delete(board: &std::path::Path, args: serde_json::Value) -> CallToolResult {
    let mut args = args;
    args["board"] = json!(board.to_str().unwrap());
    handle_delete_netclass(&args, &test_ctx()).await.unwrap()
}

/// The project file with `net_settings[key]` replaced, as a hand edit or
/// another program leaves it.
fn put_net_setting(board: &std::path::Path, key: &str, value: serde_json::Value) {
    let pro = board.with_extension("kicad_pro");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
    settings["net_settings"][key] = value;
    std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
}

fn read_project(board: &std::path::Path) -> String {
    std::fs::read_to_string(board.with_extension("kicad_pro")).unwrap()
}

/// Board Setup's delete: the class goes and its patterns name the Default
/// instead, so none is left an orphan. Another class, its pattern and the
/// board are untouched.
#[tokio::test]
async fn deleting_a_class_moves_its_patterns_to_the_default() {
    let (_dir, board) = fixture_with_nets(&["GND", "P5V", "VCC"]);
    let board_before = std::fs::read_to_string(&board).unwrap();
    for name in ["Default", "HV", "LV"] {
        create(&board, json!({ "name": name })).await;
    }
    assign(&board, "GND", "HV").await;
    assign(&board, "P5V", "HV").await;
    assign(&board, "VCC", "LV").await;

    let result = delete(&board, json!({ "name": "HV" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(body["deleted_netclass"], json!("HV"));
    assert_eq!(body["patterns_moved_to_default"], json!(["GND", "P5V"]));
    assert_eq!(body["label_assigned_nets"], json!([]));

    let pro = project_json(&board);
    let names: Vec<&str> = pro["net_settings"]["classes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert_eq!(names, ["Default", "LV"]);
    assert_eq!(
        pro["net_settings"]["netclass_patterns"],
        json!([
            { "netclass": "Default", "pattern": "GND" },
            { "netclass": "Default", "pattern": "P5V" },
            { "netclass": "LV", "pattern": "VCC" }
        ])
    );

    let read = get_classes(&board).await;
    assert_eq!(read["orphan_patterns"], json!([]), "{read}");
    assert_eq!(read["netclasses"][1]["name"], json!("LV"));
    assert_eq!(read["netclasses"][1]["matched_nets"], json!(["VCC"]));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), board_before);
}

/// Board Setup refuses the Default with this message, and so does the
/// tool, before it reads anything.
#[tokio::test]
async fn the_default_class_cannot_be_deleted() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "Default" })).await;
    let before = read_project(&board);

    let result = delete(&board, json!({ "name": "Default" })).await;
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert!(
        text_of(&result).contains("The default net class is required"),
        "{}",
        text_of(&result)
    );
    assert_eq!(read_project(&board), before);
}

#[tokio::test]
async fn deleting_a_missing_class_names_the_ones_there_are() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;
    let before = read_project(&board);

    let result = delete(&board, json!({ "name": "NOPE" })).await;
    assert!(result.is_error);
    assert!(text_of(&result).contains("HV"), "{}", text_of(&result));
    assert_eq!(read_project(&board), before);
}

/// A netclass label keeps a deleted class's name in effect. The nets
/// eeschema's cache gives the class are reported, and the cache, which
/// eeschema rebuilds from the labels, is left as it is.
#[tokio::test]
async fn label_assignments_to_a_deleted_class_are_reported_and_left_alone() {
    let (_dir, board) = fixture(true);
    for name in ["Default", "HV", "LV"] {
        create(&board, json!({ "name": name })).await;
    }
    // `/OLD` is a net_settings schema 3 entry, one class as a string.
    let assignments = json!({
        "/SIG": ["HV"],
        "/BUS0": ["HV", "LV"],
        "/OTHER": ["LV"],
        "/OLD": "HV"
    });
    put_net_setting(&board, "netclass_assignments", assignments.clone());

    let result = delete(&board, json!({ "name": "HV" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(
        body["label_assigned_nets"],
        json!(["/BUS0", "/OLD", "/SIG"])
    );
    assert!(body["note"].as_str().unwrap().contains("run_erc"), "{body}");
    assert_eq!(
        project_json(&board)["net_settings"]["netclass_assignments"],
        assignments
    );
}

/// A pattern goes by its exact text: a wildcard beside it that also fits
/// the name stays, and so does the class.
#[tokio::test]
async fn deleting_a_pattern_removes_that_entry_alone() {
    let (_dir, board) = fixture_with_nets(&["GND", "GND_A"]);
    for name in ["Default", "HV"] {
        create(&board, json!({ "name": name })).await;
    }
    put_net_setting(
        &board,
        "netclass_patterns",
        json!([
            { "netclass": "HV", "pattern": "GND" },
            { "netclass": "HV", "pattern": "GND*" }
        ]),
    );

    let result = delete(&board, json!({ "pattern": "GND" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(body["deleted_pattern"], json!("GND"));
    assert_eq!(body["netclass"], json!("HV"));

    let read = get_classes(&board).await;
    assert_eq!(read["netclasses"][1]["name"], json!("HV"));
    assert_eq!(read["netclasses"][1]["patterns"], json!(["GND*"]));
    assert_eq!(
        read["netclasses"][1]["matched_nets"],
        json!(["GND", "GND_A"])
    );
    assert_eq!(read["orphan_patterns"], json!([]));
}

/// The same text held by two classes is two entries: without netclass the
/// tool cannot tell which goes, and with it only that class's goes.
#[tokio::test]
async fn a_pattern_two_classes_hold_needs_netclass() {
    let (_dir, board) = fixture(true);
    for name in ["Default", "HV", "LV"] {
        create(&board, json!({ "name": name })).await;
    }
    put_net_setting(
        &board,
        "netclass_patterns",
        json!([
            { "netclass": "HV", "pattern": "GND" },
            { "netclass": "LV", "pattern": "GND" }
        ]),
    );
    let before = read_project(&board);

    let ambiguous = delete(&board, json!({ "pattern": "GND" })).await;
    assert_eq!(
        crate::mcp::error::extract_error_kind(&ambiguous).as_deref(),
        Some("ambiguous_target")
    );
    let body: serde_json::Value = serde_json::from_str(&text_of(&ambiguous)).unwrap();
    assert_eq!(body["error"]["candidates"], json!(["HV", "LV"]), "{body}");
    let elsewhere = delete(&board, json!({ "pattern": "GND", "netclass": "Power" })).await;
    assert!(elsewhere.is_error);
    assert!(
        text_of(&elsewhere).contains("HV, LV"),
        "{}",
        text_of(&elsewhere)
    );
    assert_eq!(read_project(&board), before);

    let result = delete(&board, json!({ "pattern": "GND", "netclass": "LV" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
        project_json(&board)["net_settings"]["netclass_patterns"],
        json!([{ "netclass": "HV", "pattern": "GND" }])
    );
}

/// A pattern naming a class that does not exist is what get_netclasses
/// reports as an orphan; deleting it leaves none.
#[tokio::test]
async fn an_orphan_pattern_can_be_deleted() {
    let (_dir, board) = fixture_with_nets(&["GND"]);
    create(&board, json!({ "name": "Default" })).await;
    put_net_setting(
        &board,
        "netclass_patterns",
        json!([{ "netclass": "Vanished", "pattern": "GND" }]),
    );
    assert_eq!(
        get_classes(&board).await["orphan_patterns"][0]["netclass"],
        json!("Vanished")
    );

    let result = delete(&board, json!({ "pattern": "GND" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(get_classes(&board).await["orphan_patterns"], json!([]));
}

/// A pattern the file does not hold names the ones it does.
#[tokio::test]
async fn deleting_a_missing_pattern_names_the_ones_there_are() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;
    assign(&board, "GND", "HV").await;
    let before = read_project(&board);

    let result = delete(&board, json!({ "pattern": "VCC" })).await;
    assert!(result.is_error);
    assert!(text_of(&result).contains("GND"), "{}", text_of(&result));
    assert_eq!(read_project(&board), before);
}

/// One of name and pattern, and netclass only beside pattern; anything
/// else is refused before the file is read.
#[tokio::test]
async fn name_and_pattern_are_given_one_at_a_time() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;
    assign(&board, "GND", "HV").await;
    let before = read_project(&board);

    for (args, field) in [
        (json!({}), "name"),
        (json!({ "name": "HV", "pattern": "GND" }), "pattern"),
        (json!({ "name": "HV", "netclass": "HV" }), "netclass"),
    ] {
        let result = delete(&board, args.clone()).await;
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument"),
            "{args}"
        );
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["error"]["field"], json!(field), "{args}");
    }
    assert_eq!(read_project(&board), before);
}

/// A moved pattern the Default already holds stays one entry, as Board
/// Setup saves it, and so does a pattern the deleted class held twice.
#[tokio::test]
async fn a_moved_pattern_the_default_holds_is_kept_once() {
    let (_dir, board) = fixture(true);
    for name in ["Default", "HV"] {
        create(&board, json!({ "name": name })).await;
    }
    put_net_setting(
        &board,
        "netclass_patterns",
        json!([
            { "netclass": "Default", "pattern": "GND" },
            { "netclass": "HV", "pattern": "GND" },
            { "netclass": "HV", "pattern": "P5V" },
            { "netclass": "HV", "pattern": "P5V" }
        ]),
    );

    let result = delete(&board, json!({ "name": "HV" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(body["patterns_moved_to_default"], json!(["GND", "P5V"]));
    assert_eq!(
        project_json(&board)["net_settings"]["netclass_patterns"],
        json!([
            { "netclass": "Default", "pattern": "GND" },
            { "netclass": "Default", "pattern": "P5V" }
        ])
    );
}

/// Copies of one entry are one assignment to KiCad, and go together.
#[tokio::test]
async fn copies_of_one_pattern_go_together() {
    let (_dir, board) = fixture(true);
    create(&board, json!({ "name": "HV" })).await;
    put_net_setting(
        &board,
        "netclass_patterns",
        json!([
            { "netclass": "HV", "pattern": "GND" },
            { "netclass": "HV", "pattern": "GND" }
        ]),
    );

    let result = delete(&board, json!({ "pattern": "GND" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
        project_json(&board)["net_settings"]["netclass_patterns"],
        json!([])
    );
}

/// No class or pattern list, absent or null as KiCad may leave it, holds
/// nothing to delete: each call is refused and the file left alone.
#[tokio::test]
async fn a_project_without_classes_or_patterns_has_nothing_to_delete() {
    let (_dir, board) = fixture(true);
    let without = read_project(&board);
    for args in [json!({ "name": "HV" }), json!({ "pattern": "GND" })] {
        let result = delete(&board, args.clone()).await;
        assert!(result.is_error, "{args}");
        assert!(text_of(&result).contains("(none)"), "{}", text_of(&result));
        assert_eq!(read_project(&board), without, "{args}");
    }

    create(&board, json!({ "name": "HV" })).await;
    put_net_setting(&board, "classes", json!(null));
    put_net_setting(&board, "netclass_patterns", json!(null));
    let nulls = read_project(&board);
    for args in [json!({ "name": "HV" }), json!({ "pattern": "GND" })] {
        let result = delete(&board, args.clone()).await;
        assert!(result.is_error, "{args}");
        assert!(text_of(&result).contains("(none)"), "{}", text_of(&result));
        assert_eq!(read_project(&board), nulls, "{args}");
    }
}

/// Deleting a class of a project KiCad wrote removes that class and moves
/// its pattern to the Default, and nothing else: every other setting,
/// class and pattern is as KiCad left it, and the board keeps its bytes.
#[tokio::test]
async fn deleting_a_class_of_a_kicad_written_project_changes_only_that_class() {
    let (_dir, board) = kicad_fixture();
    let mut expected = project_json(&board);
    expected["net_settings"]["classes"]
        .as_array_mut()
        .unwrap()
        .retain(|c| c["name"] != "USB");
    expected["net_settings"]["netclass_patterns"] =
        json!([{ "netclass": "Default", "pattern": "USB_DP" }]);
    let board_bytes = std::fs::read(&board).unwrap();

    let handler = served_handler().await;
    let result = served(
        &handler,
        "delete_netclass",
        &board,
        json!({ "name": "USB" }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(body["patterns_moved_to_default"], json!(["USB_DP"]));

    assert_eq!(project_json(&board), expected);
    assert_eq!(std::fs::read(&board).unwrap(), board_bytes);
}

/// Without a project file there is no class to delete, and none is
/// invented: the call is refused with the reason and nothing is written.
#[tokio::test]
async fn deleting_without_a_project_file_refuses_and_writes_nothing() {
    let (dir, board) = fixture(false);
    let result = delete(&board, json!({ "name": "HV" })).await;
    assert!(result.is_error, "{}", text_of(&result));
    assert!(
        text_of(&result).contains("No project file"),
        "{}",
        text_of(&result)
    );
    assert!(!board.with_extension("kicad_pro").exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
