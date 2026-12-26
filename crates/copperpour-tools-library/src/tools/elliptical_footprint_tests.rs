//! The library readers on footprints with KiCad 11's ellipses (#1910). What
//! each fixture holds is in its directory's README, as KiCad 11 draws it.

use serde_json::{Value, json};

const FOOTPRINTS: [(&str, &str); 2] = [
    (
        "fp_ellipse",
        include_str!(
            "../../../copperpour-core/tests/fixtures/elliptical_footprints_kicad11/ellipse.kicad_mod"
        ),
    ),
    (
        "fp_ellipse_arc",
        include_str!(
            "../../../copperpour-core/tests/fixtures/elliptical_footprints_kicad11/ellipse_arcs.kicad_mod"
        ),
    ),
];

async fn call(name: &str, arguments: Value) -> Value {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let result = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1910, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let mut body: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    body["is_error"] = json!(result["isError"] == true);
    body
}

#[tokio::test]
async fn an_elliptical_courtyard_is_a_courtyard() {
    for (tag, text) in FOOTPRINTS {
        let (_dir, path) = copperpour_tool_api::test_support::temp_file("X.kicad_mod", text);
        let info = call("get_footprint_info", json!({"footprint_path": path})).await;
        assert_eq!(info["has_courtyard"], true, "{tag}: {info}");
    }
}

/// The rectangle on F.Fab is not the whole outline, so it is no body.
#[tokio::test]
async fn a_3d_body_is_refused_for_an_elliptical_outline() {
    for (tag, text) in FOOTPRINTS {
        let (dir, path) = copperpour_tool_api::test_support::temp_file("X.kicad_mod", text);
        let output = dir.path().join("body.step");
        let body = call(
            "create_3d_model",
            json!({"output": output, "body": {"footprint_path": path, "height_mm": 1}}),
        )
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tag}: {body}");
        assert_eq!(body["error"]["field"], "footprint_path", "{tag}: {body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("F.Fab has unsupported non-rectangular outline graphics"),
            "{tag}: {body}"
        );
        assert!(!output.exists(), "{tag}");
    }
}
