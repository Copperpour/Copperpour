//! `edit_sheet` and `edit_sheet_pin` on a KiCad-saved sheet with a pin on each
//! edge, through the served dispatch. Every expected coordinate is the one
//! KiCad 10.0.7 keeps when it resaves the tool's output (see the fixture's
//! README), not one computed by the code under test.
use crate::mcp::handler::McpHandler;
use crate::test_support::{served_call, text_of};
use crate::tools::ServerConfig;
use copperpour_sexp::schematic::parse_at;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// eeschema-saved; sheet `child` at (50.8, 50.8), 81.28 × 50.8, with `R`,
/// `L`, `T` and `B` on its right, left, top and bottom edges.
const ROOT: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/sheet_pin_resize/sheet_pin_resize.kicad_sch");
const CHILD: &str = include_str!("../../../../copperpour-core/tests/fixtures/sheet_pin_resize/child.kicad_sch");

fn sheet() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("sheet_pin_resize.kicad_sch");
    std::fs::write(&root, ROOT).unwrap();
    std::fs::write(dir.path().join("child.kicad_sch"), CHILD).unwrap();
    (dir, root)
}

async fn call(tool: &str, arguments: Value) -> Value {
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    let result = served_call(&handler, tool, arguments).await;
    assert!(!result.is_error, "{:?}", result.content);
    serde_json::from_str(text_of(&result)).unwrap()
}

/// The `(at x y rotation)` the file holds for pin `name`, or for the
/// `Sheetfile` caption when `name` is that.
fn at_in_file(path: &Path, name: &str) -> (f64, f64, f64) {
    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    let sheet = tree.find("sheet").expect("one sheet");
    sheet
        .find_all("pin")
        .into_iter()
        .chain(sheet.find_all("property"))
        .find(|node| node.get(1).and_then(|n| n.as_str()) == Some(name))
        .and_then(parse_at)
        .unwrap_or_else(|| panic!("{name} not in the sheet"))
}

async fn resize(path: &Path, width: f64, height: f64) -> Value {
    let out = call(
        "edit_sheet",
        json!({ "schematic": path.display().to_string(), "sheet_name": "child",
                    "width": width, "height": height }),
    )
    .await;
    assert_eq!(out["changed_fields"], json!(["size"]), "{out}");
    out
}

/// The response's `sheet.pins`, as `[name, x, y]` in file order.
fn reported_pins(out: &Value) -> Value {
    Value::Array(
        out["sheet"]["pins"]
            .as_array()
            .unwrap_or_else(|| panic!("no sheet.pins in {out}"))
            .iter()
            .map(|pin| json!([pin["name"], pin["x"], pin["y"]]))
            .collect(),
    )
}

async fn move_pin(path: &Path, pin: &str, x: f64, y: f64) -> Value {
    call(
        "edit_sheet_pin",
        json!({ "schematic": path.display().to_string(), "sheet_name": "child",
                    "pin_name": pin, "x": x, "y": y }),
    )
    .await
}

#[tokio::test]
async fn editing_a_sheet_pin_keeps_kicads_pin_field_order() {
    let (_d, path) = sheet();
    move_pin(&path, "L", 132.08, 81.28).await;

    let original = copperpour_sexp::parse_sexp(ROOT).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    let saved = copperpour_sexp::parse_sexp(&written).unwrap();
    let original_pins = original.find("sheet").unwrap().find_all("pin");
    let saved_pins = saved.find("sheet").unwrap().find_all("pin");
    assert_eq!(saved_pins.len(), original_pins.len());

    for (before, after) in original_pins.into_iter().zip(saved_pins) {
        let name = before.get(1).unwrap().as_str().unwrap();
        assert_eq!(before.get(4).and_then(|node| node.head()), Some("uuid"));
        assert_eq!(before.get(5).and_then(|node| node.head()), Some("effects"));
        if name == "L" {
            let before = before.children().unwrap();
            let after = after.children().unwrap();
            assert_eq!(&after[..3], &before[..3], "{name}: pin header");
            assert_eq!(&after[4..], &before[4..], "{name}: UUID and effects");
        } else {
            assert_eq!(after, before, "{name}: untouched pin");
        }
    }
    assert_eq!(at_in_file(&path, "L"), (132.08, 81.28, 0.0));
}

/// The right and bottom edges move out, and their pins and the file
/// caption with them; the left and top pins stay.
#[tokio::test]
async fn growing_a_sheet_carries_the_right_and_bottom_pins() {
    let (_d, path) = sheet();
    let out = resize(&path, 101.6, 63.5).await;

    assert_eq!(
        reported_pins(&out),
        json!([
            ["R", 152.4, 71.12],
            ["L", 50.8, 71.12],
            ["T", 71.12, 50.8],
            ["B", 91.44, 114.3]
        ])
    );

    assert_eq!(at_in_file(&path, "R"), (152.4, 71.12, 0.0));
    assert_eq!(at_in_file(&path, "B"), (91.44, 114.3, 270.0));
    assert_eq!(at_in_file(&path, "L"), (50.8, 71.12, 180.0));
    assert_eq!(at_in_file(&path, "T"), (71.12, 50.8, 90.0));
    assert_eq!(at_in_file(&path, "Sheetfile"), (50.8, 114.935, 0.0));
}

/// A pin left past the end of a shrunken edge lands on its corner, where
/// KiCad would otherwise put it on load.
#[tokio::test]
async fn shrinking_a_sheet_pulls_its_pins_back_onto_the_edges() {
    let (_d, path) = sheet();
    let out = resize(&path, 30.48, 17.78).await;

    assert_eq!(
        reported_pins(&out),
        json!([
            ["R", 81.28, 68.58],
            ["L", 50.8, 68.58],
            ["T", 71.12, 50.8],
            ["B", 81.28, 68.58]
        ])
    );

    assert_eq!(at_in_file(&path, "R"), (81.28, 68.58, 0.0));
    assert_eq!(at_in_file(&path, "L"), (50.8, 68.58, 180.0));
    assert_eq!(at_in_file(&path, "B"), (81.28, 68.58, 270.0));
    assert_eq!(at_in_file(&path, "T"), (71.12, 50.8, 90.0));
    assert_eq!(at_in_file(&path, "Sheetfile"), (50.8, 69.215, 0.0));
}

/// Moved onto the right edge without `side`, the left pin is turned to it.
#[tokio::test]
async fn a_pin_moved_to_another_edge_takes_that_edge() {
    let (_d, path) = sheet();
    let out = move_pin(&path, "L", 132.08, 81.28).await;

    assert_eq!(out["changed_fields"], json!(["position", "side"]), "{out}");
    assert_eq!(out["pin"]["side"], "right", "{out}");
    assert_eq!(at_in_file(&path, "L"), (132.08, 81.28, 0.0));

    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        written.contains("(dnp no)\n\t\t(fields_autoplaced yes)"),
        "edit_sheet_pin must keep the KiCad sheet flag after dnp"
    );
}

/// Sliding along its own edge moves the pin and nothing else.
#[tokio::test]
async fn a_pin_moved_along_its_own_edge_keeps_its_side() {
    let (_d, path) = sheet();
    let out = move_pin(&path, "R", 132.08, 86.36).await;

    assert_eq!(out["changed_fields"], json!(["position"]), "{out}");
    assert_eq!(out["pin"]["side"], "right", "{out}");
    assert_eq!(at_in_file(&path, "R"), (132.08, 86.36, 0.0));
}

/// A corner is on two edges. The pin keeps the one it already names
/// rather than taking whichever edge is listed first.
#[tokio::test]
async fn a_pin_moved_to_a_corner_of_its_edge_keeps_its_side() {
    let (_d, path) = sheet();
    let out = move_pin(&path, "T", 132.08, 50.8).await;

    assert_eq!(out["changed_fields"], json!(["position"]), "{out}");
    assert_eq!(out["pin"]["side"], "top", "{out}");
    assert_eq!(at_in_file(&path, "T"), (132.08, 50.8, 90.0));

    let out = move_pin(&path, "B", 50.8, 101.6).await;
    assert_eq!(out["changed_fields"], json!(["position"]), "{out}");
    assert_eq!(out["pin"]["side"], "bottom", "{out}");
    assert_eq!(at_in_file(&path, "B"), (50.8, 101.6, 270.0));
}

/// A corner of two edges the pin is not on takes the first of them in
/// `right, left, top, bottom`: the left pin at the top-right corner is a
/// right pin.
#[tokio::test]
async fn a_pin_moved_to_a_corner_of_two_other_edges_takes_the_first() {
    let (_d, path) = sheet();
    let out = move_pin(&path, "L", 132.08, 50.8).await;

    assert_eq!(out["changed_fields"], json!(["position", "side"]), "{out}");
    assert_eq!(out["pin"]["side"], "right", "{out}");
    assert_eq!(at_in_file(&path, "L"), (132.08, 50.8, 0.0));
}
