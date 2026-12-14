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

/// U1 has a single pin at (100,80), sitting strictly mid-segment on a wire
/// from (90,80) to (110,80).
fn midwire_schematic(with_junction: bool) -> (tempfile::TempDir, std::path::PathBuf) {
    let junction = if with_junction {
        "\t(junction (at 100 80) (diameter 0) (color 0 0 0 0) (uuid \"j1\"))\n"
    } else {
        ""
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("midwire.kicad_sch");
    std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Test:P1\"\n\t\t\t(symbol \"P1_1_1\"\n\t\t\t\t(pin passive line (at 0 0 0) (length 2.54)\n\t\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t)\n\t(wire\n\t\t(pts (xy 90 80) (xy 110 80))\n\t\t(uuid \"w1\")\n\t)\n{junction}\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 100 80 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\"\n\t\t\t(at 100 75 0)\n\t\t)\n\t)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();
    (dir, path)
}

/// KiCad connects a pin mid-wire only through a junction dot; the
/// validator must mirror that instead of demanding a wire endpoint.
#[tokio::test]
async fn midwire_pin_connects_with_junction_only() {
    for (with_junction, expect_valid) in [(true, true), (false, false)] {
        let (_d, path) = midwire_schematic(with_junction);
        let result = handle_validate_component_connections(
            &json!({ "schematic": path.display().to_string() }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            body["valid"].as_bool(),
            Some(expect_valid),
            "with_junction={with_junction}: {body}"
        );
    }
}

fn typed_pin_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typed-pins.kicad_sch");
    std::fs::write(
        &path,
        r#"(kicad_sch
  (version 20260306)
  (generator "eeschema")
  (uuid "root")
  (lib_symbols
    (symbol "Test:Typed"
      (symbol "Typed_1_1"
        (pin no_connect line (at 0 0 0) (length 0)
          (name "NC" (effects (font (size 1.27 1.27))))
          (number "1" (effects (font (size 1.27 1.27)))))
        (pin power_in line (at 0 2.54 0) (length 2.54)
          (name "VDD" (effects (font (size 1.27 1.27))))
          (number "2" (effects (font (size 1.27 1.27)))))
        (pin output line (at 0 5.08 0) (length 2.54)
          (name "OUT" (effects (font (size 1.27 1.27))))
          (number "3" (effects (font (size 1.27 1.27))))))
      (symbol "Typed_2_1"
        (pin input line (at 0 7.62 0) (length 2.54)
          (name "OTHER_UNIT" (effects (font (size 1.27 1.27))))
          (number "4" (effects (font (size 1.27 1.27))))))))
  (symbol
    (lib_id "Test:Typed")
    (at 100 80 0)
    (unit 1)
    (uuid "u1")
    (property "Reference" "U1" (at 100 75 0))
    (property "Value" "Typed" (at 100 77 0)))
  (sheet_instances (path "/" (page "1"))))
"#,
    )
    .unwrap();
    (dir, path)
}

async fn validate_components_json(
    schematic: &std::path::Path,
    ignore_power_pins: bool,
) -> serde_json::Value {
    let result = handle_validate_component_connections(
        &json!({
            "schematic": schematic.display().to_string(),
            "ignore_power_pins": ignore_power_pins
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn declared_no_connect_and_other_unit_pins_are_not_reported() {
    let (_dir, path) = typed_pin_schematic();
    let body = validate_components_json(&path, false).await;
    let pins = body["unconnected_pins"].as_array().unwrap();

    assert_eq!(body["unconnected_count"], 2);
    assert_eq!(pins[0]["pin"], "2");
    assert_eq!(pins[0]["pin_type"], "power_in");
    assert_eq!(pins[1]["pin"], "3");
    assert_eq!(pins[1]["pin_type"], "output");
    assert!(pins.iter().all(|pin| pin["pin"] != "1"));
    assert!(pins.iter().all(|pin| pin["pin"] != "4"));
}

#[tokio::test]
async fn ignore_power_pins_option_is_effective() {
    let (_dir, path) = typed_pin_schematic();
    let body = validate_components_json(&path, true).await;
    let pins = body["unconnected_pins"].as_array().unwrap();

    assert_eq!(body["unconnected_count"], 1);
    assert_eq!(pins[0]["pin"], "3");
    assert_eq!(pins[0]["pin_type"], "output");
}
