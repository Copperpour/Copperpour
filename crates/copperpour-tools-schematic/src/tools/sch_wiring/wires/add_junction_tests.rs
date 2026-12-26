use crate::tools::sch_wiring::wires::*;
use serde_json::json;

use crate::mcp::handler::McpHandler;
use crate::test_support::{served_call, text_of};
use crate::tools::ServerConfig;
use copperpour_sexp::geometry::points_coincident;
use serde_json::Value;
use std::time::{Duration, SystemTime};

/// eeschema-saved; its T at (120.65, 170.18) already has its dot, and
/// (190.5, 140.0) is a plain crossing with none (see `RECONCILE_SCH`).
const SHEET: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/junction_reconcile.kicad_sch");
/// An mtime no write can leave behind.
fn aged() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1)
}

fn sheet() -> (tempfile::TempDir, std::path::PathBuf) {
    copperpour_tool_api::test_support::temp_file("junction_reconcile.kicad_sch", SHEET)
}

fn dots_at(path: &std::path::Path, x: f64, y: f64) -> usize {
    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    copperpour_sexp::schematic::extract_junctions(&tree)
        .iter()
        .filter(|&&(jx, jy)| points_coincident(x, y, jx, jy, 0.01))
        .count()
}

fn mtime(path: &std::path::Path) -> SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

fn age(path: &std::path::Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(aged())
        .unwrap();
}

use crate::tools::sch_wiring::test_support::handler;

async fn call(handler: &McpHandler, tool: &str, arguments: Value) -> Value {
    let result = served_call(handler, tool, arguments).await;
    assert!(!result.is_error, "{:?}", result.content);
    serde_json::from_str(text_of(&result)).unwrap()
}

/// A dot already at the T is reported, not stacked, and the file is not
/// rewritten (#281).
#[tokio::test]
async fn add_junction_on_a_dotted_t_adds_and_writes_nothing() {
    let (_d, path) = sheet();
    age(&path);
    let out = call(
        &handler().await,
        "add_junction",
        json!({ "schematic": path.display().to_string(), "x": 120.65, "y": 170.18 }),
    )
    .await;
    assert_eq!(out["already_present"], json!(true), "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
    assert_eq!(mtime(&path), aged(), "file rewritten");
}

/// A new point gets one dot, as KiCad saves one, and a second call at it adds
/// none.
#[tokio::test]
async fn add_junction_twice_leaves_one_dot() {
    let (_d, path) = sheet();
    let args = json!({ "schematic": path.display().to_string(), "x": 190.5, "y": 140.0 });
    let handler = handler().await;
    let first = call(&handler, "add_junction", args.clone()).await;
    assert_eq!(first["already_present"], json!(false), "{first}");
    let second = call(&handler, "add_junction", args).await;
    assert_eq!(second["already_present"], json!(true), "{second}");
    assert_eq!(dots_at(&path, 190.5, 140.0), 1);
    let saved = std::fs::read_to_string(&path).unwrap();
    let dot = "\t(junction\n\t\t(at 190.5 140)\n\t\t(diameter 0)\n\t\t(color 0 0 0 0)\n\t\t(uuid ";
    assert!(saved.contains(dot), "not as KiCad saves a dot: {saved}");
}

/// `added` counts the dots written: a point listed twice and one already
/// dotted are `already_present` (#281).
#[tokio::test]
async fn batch_add_junction_counts_only_the_dots_it_writes() {
    let (_d, path) = sheet();
    let out = call(
        &handler().await,
        "batch_add_junction",
        json!({ "schematic": path.display().to_string(), "positions": [
            { "x": 120.65, "y": 170.18 }, { "x": 190.5, "y": 140.0 }, { "x": 190.5, "y": 140.0 }
        ] }),
    )
    .await;
    assert_eq!(out, json!({ "added": 1, "already_present": 2 }));
    assert_eq!(dots_at(&path, 120.65, 170.18), 1);
    assert_eq!(dots_at(&path, 190.5, 140.0), 1);
}

/// A batch that adds nothing leaves the file alone.
#[tokio::test]
async fn batch_add_junction_of_present_dots_writes_nothing() {
    let (_d, path) = sheet();
    age(&path);
    let out = call(
        &handler().await,
        "batch_add_junction",
        json!({ "schematic": path.display().to_string(), "positions": [
            { "x": 120.65, "y": 170.18 }, { "x": 120.65, "y": 139.7 }
        ] }),
    )
    .await;
    assert_eq!(out, json!({ "added": 0, "already_present": 2 }));
    assert_eq!(mtime(&path), aged(), "file rewritten");
}

/// A position missing `x` or `y` is refused by name at the schema gate
/// before anything is written, rather than becoming a dot at 0 on that
/// axis (#282).
#[tokio::test]
async fn batch_add_junction_refuses_a_position_missing_a_coordinate() {
    let handler = handler().await;
    for (positions, field, reason) in [
        (
            json!([{ "x": 5 }]),
            "positions[0].y",
            "\"y\" is a required property",
        ),
        (
            json!([{}]),
            "positions[0].x",
            "\"x\" is a required property",
        ),
        (
            json!([{ "x": 190.5, "y": 140.0 }, { "y": 30.0 }]),
            "positions[1].x",
            "\"x\" is a required property",
        ),
    ] {
        let (_d, path) = sheet();
        let result = served_call(
            &handler,
            "batch_add_junction",
            json!({ "schematic": path.display().to_string(), "positions": positions }),
        )
        .await;
        let body: Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!(field), "{body}");
        assert_eq!(body["error"]["reason"], json!(reason), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET, "{field}");
    }
}

/// The handler refuses the same positions when the schema gate is not in
/// front of it, and a non-numeric coordinate as well.
#[tokio::test]
async fn batch_add_junction_handler_checks_every_position_first() {
    for (positions, field) in [
        (
            json!([{ "x": 190.5, "y": 140.0 }, { "x": 30.0 }]),
            "positions[1].y",
        ),
        (json!([{ "x": "190.5", "y": 140.0 }]), "positions[0].x"),
    ] {
        let (_d, path) = sheet();
        let result = handle_batch_add_junction(
            &json!({ "schematic": path.display().to_string(), "positions": positions }),
            &crate::tools::ToolContext::<crate::tools::Standalone>::new(
                ServerConfig::default(),
                std::sync::Arc::new(crate::router::ToolRouter::empty()),
            ),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{:?}", result.content);
        let body: Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["field"], json!(field), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET, "{field}");
    }
}

/// KiCad holding the sheet refuses even a call that would add nothing,
/// since its unsaved state may lack the dot the file shows.
#[tokio::test]
async fn add_junction_refuses_while_kicad_holds_the_sheet() {
    let (dir, path) = sheet();
    std::fs::write(dir.path().join("~junction_reconcile.kicad_sch.lck"), "{}").unwrap();
    let handler = handler().await;
    for (x, y) in [(120.65, 170.18), (190.5, 140.0)] {
        let result = served_call(
            &handler,
            "add_junction",
            json!({ "schematic": path.display().to_string(), "x": x, "y": y }),
        )
        .await;
        let body: Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(
            body["error"]["kind"],
            json!("conflict"),
            "({x}, {y}): {body}"
        );
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
}

/// A save between the read and the write is refused as `conflict` and kept.
#[tokio::test]
async fn batch_add_junction_keeps_a_save_made_after_its_read() {
    let (_d, path) = sheet();
    let saved = SHEET.replacen("(paper \"A4\")", "(paper \"A3\")", 1);
    assert_ne!(saved, SHEET);
    crate::tools::write_hook::set(saved.clone());
    let result = served_call(
        &handler().await,
        "batch_add_junction",
        json!({ "schematic": path.display().to_string(),
                "positions": [{ "x": 190.5, "y": 140.0 }] }),
    )
    .await;
    assert!(!crate::tools::write_hook::armed(), "the write never ran");
    let body: Value = serde_json::from_str(text_of(&result)).unwrap();
    assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

/// The readback refuses a file missing a requested dot, or holding an extra one.
#[test]
fn junctions_landed_refuses_a_missing_or_extra_dot() {
    let tree = copperpour_sexp::parse_sexp(SHEET).unwrap();
    let n = copperpour_sexp::schematic::extract_junctions(&tree).len();
    assert!(junctions_landed(SHEET, &[(120.65, 170.18)], n));
    assert!(
        !junctions_landed(SHEET, &[(190.5, 140.0)], n),
        "missing dot"
    );
    assert!(
        !junctions_landed(SHEET, &[(120.65, 170.18)], n + 1),
        "wrong total"
    );
}
