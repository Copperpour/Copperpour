//! The library footprint tools on a file KiCad 11.0.0-rc1 saved, whose
//! `(footprint …)` is nested in a `(kicad_footprint_lib …)` root (#1760).

use serde_json::{Value, json};
use std::path::Path;

const KICAD11: &str =
    include_str!("../../../copperpour-core/tests/fixtures/footprint_lib_root_kicad11.kicad_mod");
/// Everything before the footprint: the root and the file's format version.
const HEADER: &str = "(kicad_footprint_lib\n\t(version 20261031)\n\t(generator \
                      \"kicad_footprint_editor\")\n\t(generator_version \"11.0\")\n\t(footprint \"";

async fn call(name: &str, arguments: Value) -> Value {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let result = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1760, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_ne!(result["isError"], true, "{name}: {text}");
    serde_json::from_str(text).unwrap()
}

/// The footprint in `path`, once the file proves to be the KiCad 11 root with
/// its header as KiCad wrote it and nothing after the footprint.
fn nested_footprint(path: &Path) -> copperpour_sexp::SexpNode {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.starts_with(HEADER), "{text}");
    let root = copperpour_sexp::parse_sexp(&text).unwrap();
    let children = root.children().unwrap();
    assert_eq!(children.len(), 5, "{text}");
    children[4].clone()
}

/// Every tool that edits a library footprint edits the nested one and keeps
/// the root. A margin of 0 is taken only by a format after 20240201, which is
/// the root's version here, as the footprint has none.
#[tokio::test]
async fn every_footprint_edit_keeps_the_kicad_11_root() {
    let without = |from: &str, to: &str| {
        let (start, end) = (KICAD11.find(from).unwrap(), KICAD11.find(to).unwrap());
        format!("{}{}", &KICAD11[..start], &KICAD11[end..])
    };
    let no_model = format!(
        "{}\t)\n)\n",
        &KICAD11[..KICAD11.find("\t\t(model").unwrap()]
    );
    let no_pads = without("\t\t(pad \"1\"", "\t\t(embedded_fonts")
        .replace(&KICAD11[KICAD11.find("\t\t(model").unwrap()..], "\t)\n)\n");
    let line = json!([{
        "type": "line", "start": {"x": -3.0, "y": 0.0}, "end": {"x": 3.0, "y": 0.0},
        "stroke_width_mm": 0.12
    }]);
    let cases = [
        (
            KICAD11,
            "set_footprint_metadata",
            json!({
                "description": "edited",
                "solder_mask_margin": 0,
                "net_tie_pad_groups": ["1, 2"],
                "field_placements": {"Reference": {"hide": true}}
            }),
            vec![
                "(descr \"edited\")",
                "(solder_mask_margin 0)",
                "(net_tie_pad_groups \"1, 2\")",
            ],
        ),
        (
            KICAD11,
            "edit_footprint_pad",
            json!({"pad_number": "1", "solder_mask_margin": 0}),
            vec!["(solder_mask_margin 0)"],
        ),
        (
            no_model.as_str(),
            "set_footprint_models",
            json!({"mode": "append", "models": [{"path": "added.step"}]}),
            vec!["(model \"added.step\""],
        ),
        (
            no_pads.as_str(),
            "set_footprint_graphics",
            json!({"selector": {"layer": "Cmts.User"}, "mode": "append", "graphics": line}),
            vec!["(layer \"Cmts.User\")"],
        ),
        (
            no_pads.as_str(),
            "set_footprint_graphics",
            json!({"selector": {"layer": "Cmts.User"}, "mode": "replace", "graphics": line}),
            vec!["(layer \"Cmts.User\")"],
        ),
        (
            KICAD11,
            "set_footprint_rule_areas",
            json!({"mode": "append", "rule_areas": [{
                "layers": ["F.Cu"], "rect": {"x1": -1.0, "y1": -1.0, "x2": 1.0, "y2": 1.0}
            }]}),
            vec!["(zone", "(keepout"],
        ),
    ];
    for (before, tool, mut arguments, expected) in cases {
        let (_dir, path) =
            copperpour_tool_api::test_support::temp_file("C_0603_1608Metric.kicad_mod", before);
        arguments["footprint_path"] = json!(path);

        call(tool, arguments).await;

        nested_footprint(&path);
        let after = std::fs::read_to_string(&path).unwrap();
        for written in expected {
            assert!(!before.contains(written), "{tool}: {written}");
            assert!(after.contains(written), "{tool}: {after}");
        }
    }
}

#[tokio::test]
async fn a_rename_keeps_the_kicad_11_root() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("C.pretty");
    std::fs::create_dir(&library).unwrap();
    std::fs::write(library.join("C_0603_1608Metric.kicad_mod"), KICAD11).unwrap();

    let body = call(
        "rename_footprint",
        json!({"library_path": library, "footprint_name": "C_0603_1608Metric", "new_name": "C2"}),
    )
    .await;

    assert_eq!(body["value"]["current"], "C2");
    let footprint = nested_footprint(&library.join("C2.kicad_mod"));
    assert_eq!(footprint.get(1).unwrap().as_str(), Some("C2"));
}

#[tokio::test]
async fn the_footprint_in_a_kicad_11_root_is_read() {
    let (dir, path) =
        copperpour_tool_api::test_support::temp_file("C_0603_1608Metric.kicad_mod", KICAD11);

    let info = call(
        "get_footprint_info",
        json!({"footprint_path": path, "include_pads": true, "include_graphics": true}),
    )
    .await;
    assert_eq!(info["name"], "C_0603_1608Metric");
    assert_eq!(info["pads"].as_array().unwrap().len(), 2);
    assert_eq!(info["has_courtyard"], true);
    assert_eq!(info["has_3d_model"], true);
    assert_eq!(info["fields"][1]["layer"], "F.Fab", "{info}");
    assert_eq!(info["graphic_count"], 5);

    let model = call(
        "create_3d_model",
        json!({"output": dir.path().join("body.step"),
               "body": {"footprint_path": path, "height_mm": 0.8}}),
    )
    .await;
    assert!(model.to_string().contains("F.Fab"), "{model}");
}

/// An older file has its version on the footprint already, so it is read as
/// it is, without a second one.
#[test]
fn a_footprint_file_before_kicad_11_is_read_unchanged() {
    let kicad10 =
        include_str!("../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod");
    assert_eq!(crate::tools::footprint_text(kicad10), kicad10);
}
