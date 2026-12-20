//! #920: `add_wire` and `batch_add_wire` report each new wire's UUID and
//! only the junction dots the call itself wrote.

use crate::tools::sch_wiring::test_support::{handler, serve};
use copperpour_sexp::{parser::parse_sexp, schematic::extract_wires};
use serde_json::json;

/// A KiCad-resaved sheet with no wires near the points below.
fn sheet() -> (tempfile::TempDir, std::path::PathBuf) {
    copperpour_tool_api::test_support::temp_file(
        "wire_end_junctions_kicad10.kicad_sch",
        include_str!(
            "../../../../../copperpour-core/tests/fixtures/wire_end_junctions_kicad10.kicad_sch"
        ),
    )
}

async fn ok(
    handler: &crate::mcp::handler::McpHandler,
    tool: &str,
    path: &std::path::Path,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let body = serve(handler, tool, path, arguments).await;
    assert_eq!(body["is_error"], json!(false), "{tool}: {body}");
    body
}

fn wire(x1: f64, y1: f64, x2: f64, y2: f64) -> serde_json::Value {
    json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2 })
}

/// The reported wire, as the saved sheet holds the wire with its `uuid`.
fn assert_saved(path: &std::path::Path, reported: &serde_json::Value) {
    let uuid = reported["uuid"].as_str().expect("wire uuid");
    let saved = extract_wires(&parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap());
    let found = saved
        .iter()
        .find(|w| w.uuid.as_deref() == Some(uuid))
        .unwrap_or_else(|| panic!("no saved wire {uuid}: {saved:?}"));
    assert_eq!(
        wire(found.x1, found.y1, found.x2, found.y2),
        json!({ "x1": reported["x1"], "y1": reported["y1"], "x2": reported["x2"], "y2": reported["y2"] }),
    );
}

fn saved_junctions(path: &std::path::Path) -> Vec<(f64, f64)> {
    copperpour_sexp::schematic::extract_junctions(
        &parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap(),
    )
}

/// A branch onto a rail forms a T and reports its dot. A third wire through
/// the same dot reports none, and the reported UUID deletes its wire.
#[tokio::test]
async fn add_wire_reports_its_uuid_and_only_the_dot_it_wrote() {
    let handler = handler().await;
    let (_dir, path) = sheet();

    let rail = ok(
        &handler,
        "add_wire",
        &path,
        wire(101.6, 101.6, 127.0, 101.6),
    )
    .await;
    assert_eq!(rail["junctions_added"], json!([]), "{rail}");
    assert_saved(&path, &rail["added_wire"]);

    let branch = ok(&handler, "add_wire", &path, wire(114.3, 88.9, 114.3, 101.6)).await;
    let mut ends = branch["added_wire"].clone();
    ends.as_object_mut().unwrap().remove("uuid");
    assert_eq!(ends, wire(114.3, 88.9, 114.3, 101.6));
    assert_eq!(
        branch["junctions_added"],
        json!([{ "x": 114.3, "y": 101.6 }])
    );
    assert_saved(&path, &branch["added_wire"]);
    assert_eq!(saved_junctions(&path), [(114.3, 101.6)]);
    let dot = ok(
        &handler,
        "add_junction",
        &path,
        json!({ "x": 114.3, "y": 101.6 }),
    )
    .await;
    assert_eq!(dot["already_present"], json!(true), "{dot}");

    let through = ok(
        &handler,
        "add_wire",
        &path,
        wire(114.3, 114.3, 114.3, 101.6),
    )
    .await;
    assert_eq!(through["junctions_added"], json!([]), "{through}");
    assert_eq!(saved_junctions(&path), [(114.3, 101.6)]);

    let uuid = branch["added_wire"]["uuid"].clone();
    let deleted = crate::test_support::served_call(
        &handler,
        "delete_schematic_wire",
        json!({ "schematic": path.display().to_string(), "uuid": uuid }),
    )
    .await;
    assert!(!deleted.is_error, "{deleted:?}");
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains(uuid.as_str().unwrap())
    );
}

/// `wires` follows the input order; `junctions_added` leaves out the dot the
/// first batch wrote, which the second batch's first wire runs into.
#[tokio::test]
async fn batch_add_wire_reports_wires_in_order_and_only_new_dots() {
    let handler = handler().await;
    let (_dir, path) = sheet();

    let first = ok(
        &handler,
        "batch_add_wire",
        &path,
        json!({ "wires": [wire(101.6, 101.6, 127.0, 101.6), wire(114.3, 88.9, 114.3, 101.6)] }),
    )
    .await;
    assert_eq!(
        first["junctions_added"],
        json!([{ "x": 114.3, "y": 101.6 }])
    );

    let requested = [
        wire(114.3, 114.3, 114.3, 101.6),
        wire(101.6, 127.0, 127.0, 127.0),
        wire(114.3, 139.7, 114.3, 127.0),
    ];
    let second = ok(
        &handler,
        "batch_add_wire",
        &path,
        json!({ "wires": requested }),
    )
    .await;
    assert_eq!(second["added_wires"], json!(3), "{second}");
    assert_eq!(
        second["junctions_added"],
        json!([{ "x": 114.3, "y": 127.0 }])
    );
    let wires = second["wires"].as_array().expect("wires array");
    assert_eq!(wires.len(), requested.len(), "{second}");
    for (reported, asked) in wires.iter().zip(&requested) {
        let mut ends = reported.clone();
        ends.as_object_mut().unwrap().remove("uuid");
        assert_eq!(&ends, asked);
        assert_saved(&path, reported);
    }
    assert_eq!(saved_junctions(&path), [(114.3, 101.6), (114.3, 127.0)]);

    let uuid = wires[2]["uuid"].as_str().unwrap();
    let deleted = crate::test_support::served_call(
        &handler,
        "delete_schematic_wire",
        json!({ "schematic": path.display().to_string(), "uuid": uuid }),
    )
    .await;
    assert!(!deleted.is_error, "{deleted:?}");
    assert!(!std::fs::read_to_string(&path).unwrap().contains(uuid));
}
