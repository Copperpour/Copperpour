use super::*;
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
use std::sync::Arc;

fn test_ctx() -> ToolContext {
    ToolContext::<crate::tools::Standalone>::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    )
}

/// The retained nodes are from KiCad 10's stock Device:R definition; the
/// surrounding schematic is reduced to what this read-only query needs.
fn schematic() -> &'static str {
    r#"(kicad_sch
	(version 20260206)
	(generator "eeschema")
	(lib_symbols
		(symbol "Device:R"
			(symbol "R_0_1"
				(rectangle
					(start -1.016 -2.54)
					(end 1.016 2.54)
					(stroke (width 0.254) (type default))
					(fill (type none))
				)
			)
			(symbol "R_1_1"
				(pin passive line
					(at 0 3.81 270)
					(length 1.27)
					(name "" (effects (font (size 1.27 1.27))))
					(number "1" (effects (font (size 1.27 1.27))))
				)
				(pin passive line
					(at 0 -3.81 90)
					(length 1.27)
					(name "" (effects (font (size 1.27 1.27))))
					(number "2" (effects (font (size 1.27 1.27))))
				)
			)
		)
	)
	(symbol
		(lib_id "Device:R")
		(at 100 50 0)
		(unit 1)
		(uuid "r1")
		(property "Reference" "R1" (at 102 50 90))
		(property "Value" "10k" (at 100 50 90))
	)
)
"#
}

fn response_json(result: &CallToolResult) -> serde_json::Value {
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text result");
    };
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn schematic_layout_bounds_enclose_graphics_and_pin_tips() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("layout.kicad_sch");
    std::fs::write(&path, schematic()).unwrap();

    let result = handle_get_layout(
        &json!({
            "schematic": path.to_string_lossy(),
            "include_wires": false,
            "include_labels": false
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let result = response_json(&result);

    assert_eq!(result["bounds_resolved"], 1);
    assert_eq!(result["bounds_unresolved"], json!([]));
    assert_eq!(result["bounding_box"]["x_min"], 98.984);
    assert_eq!(result["bounding_box"]["x_max"], 101.016);
    assert_eq!(result["bounding_box"]["y_min"], 46.19);
    assert_eq!(result["bounding_box"]["y_max"], 53.81);
    assert_eq!(result["components"][0]["bounds"], result["bounding_box"]);
    assert_ne!(
        result["bounding_box"]["x_min"], 100.0,
        "an origin-only box reproduces the old false result"
    );
}

/// A real eeschema save (KiCad's ecc83 demo): U1 is placed as three units
/// of the embedded dual triode — two identical triode units and one
/// heater unit with different library geometry. Every placement must get
/// its own resolved bounds from its OWN unit's drawing, or a multi-unit
/// component reports one unit's box three times.
#[tokio::test]
async fn every_placed_unit_gets_bounds_from_its_own_geometry() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("ecc83.kicad_sch");
    std::fs::write(
        &path,
        include_str!("../../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch"),
    )
    .unwrap();

    let result = handle_get_layout(&json!({ "schematic": path.to_string_lossy() }), &test_ctx())
        .await
        .unwrap();
    let result = response_json(&result);

    assert_eq!(result["bounds_unresolved"], json!([]), "{result}");
    let u1_boxes: Vec<(f64, f64)> = result["components"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|component| component["reference"] == "U1")
        .map(|component| {
            let bounds = &component["bounds"];
            assert!(
                !bounds.is_null(),
                "every U1 placement resolves bounds: {component}"
            );
            (
                bounds["width"].as_f64().unwrap(),
                bounds["height"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(u1_boxes.len(), 3, "three placed units of U1");
    let distinct: std::collections::BTreeSet<String> = u1_boxes
        .iter()
        .map(|(w, h)| format!("{w:.3}x{h:.3}"))
        .collect();
    assert!(
        distinct.len() >= 2,
        "the heater unit's geometry differs from the triodes', so one \
             shared box means unit selection is broken: {u1_boxes:?}"
    );
}

#[tokio::test]
async fn unresolved_geometry_is_named_and_its_origin_remains_covered() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("unresolved.kicad_sch");
    let source = schematic().replace(
            "\n)\n",
            "\n\t(symbol\n\t\t(lib_id \"Missing:Part\")\n\t\t(at 120 60 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\")\n\t)\n)\n",
        );
    std::fs::write(&path, source).unwrap();

    let result = handle_get_layout(&json!({"schematic": path.to_string_lossy()}), &test_ctx())
        .await
        .unwrap();
    let result = response_json(&result);

    assert_eq!(result["bounds_resolved"], 1);
    assert_eq!(result["bounds_unresolved"], json!(["U1"]));
    assert_eq!(result["components"][1]["bounds"], serde_json::Value::Null);
    assert_eq!(result["bounding_box"]["x_max"], 120.0);
    assert_eq!(result["bounding_box"]["y_max"], 60.0);
}
