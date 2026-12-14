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

/// One pin per edge, plus two pins stacked on one endpoint. Placed at
/// (100, 100): west tip (89.84, 100), east (110.16, 100), north
/// (100, 89.84), south (100, 110.16), stack (89.84, 94.92).
fn quad_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let pin = |x: f64, y: f64, angle: f64, name: &str, number: &str| {
        format!(
            "        (pin passive line (at {x} {y} {angle}) (length 2.54)\n\
                 \x20         (name \"{name}\") (number \"{number}\"))\n"
        )
    };
    let body = format!(
        "{}{}{}{}{}{}",
        pin(-10.16, 0.0, 0.0, "WEST", "1"),
        pin(10.16, 0.0, 180.0, "EAST", "2"),
        pin(0.0, 10.16, 270.0, "NORTH", "3"),
        pin(0.0, -10.16, 90.0, "SOUTH", "4"),
        pin(-10.16, 5.08, 0.0, "GND", "5"),
        pin(-10.16, 5.08, 0.0, "GND", "6"),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quad.kicad_sch");
    std::fs::write(
        &path,
        format!(
            "(kicad_sch\n  (version 20250610)\n  (generator \"copperpour\")\n  \
                 (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  \
                 (lib_symbols\n    (symbol \"Test:QUAD\"\n      (symbol \"QUAD_1_1\"\n\
                 {body}      )\n    )\n  )\n  (symbol\n    (lib_id \"Test:QUAD\")\n    \
                 (at 100 100 0)\n    (unit 1)\n    \
                 (property \"Reference\" \"U1\" (at 100 90 0))\n    \
                 (property \"Value\" \"QUAD\" (at 100 110 0))\n  )\n)\n"
        ),
    )
    .unwrap();
    (dir, path)
}

/// The `(at x y ROT)` and justify of the label for `net`.
fn label_of(body: &str, net: &str) -> (String, String) {
    let start = body
        .find(&format!("(label \"{net}\""))
        .expect("label present");
    let block = &body[start..];
    let end = block.find("(uuid").unwrap_or(block.len());
    let block = &block[..end];
    let at = {
        let i = block.find("(at ").expect("at present") + 4;
        block[i..][..block[i..].find(')').unwrap()]
            .trim()
            .to_string()
    };
    let justify = match block.find("(justify ") {
        Some(j) => {
            let rest = &block[j + "(justify ".len()..];
            rest[..rest.find(')').unwrap()].trim().to_string()
        }
        None => "<none>".to_string(),
    };
    (at, justify)
}

async fn connect(path: &std::path::Path, net: &str, pin_number: &str) -> String {
    let result = handle_batch_connect_to_net(
        &json!({
            "schematic": path.display().to_string(),
            "net_name": net,
            "pins": [{ "reference": "U1", "pin_number": pin_number }]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");
    std::fs::read_to_string(path).unwrap()
}

/// The reported bug: a left-edge pin's label was written at rotation 0,
/// so its text ran east across the body, over the pin names.
#[tokio::test]
async fn a_left_edge_pin_gets_a_label_reading_away_from_the_body() {
    let (_d, path) = quad_schematic();
    let after = connect(&path, "SWDIO", "1").await;
    assert_eq!(
        label_of(&after, "SWDIO"),
        ("89.84 100 180".into(), "right bottom".into())
    );
    assert!(copperpour_sexp::parse_sexp(&after).is_ok(), "{after}");
    assert!(
        !after
            .lines()
            .any(|line| line.ends_with(' ') || line.ends_with('\t')),
        "label insertion must not leave the symbol line's indent behind: {after:?}"
    );
}

#[tokio::test]
async fn a_right_edge_pin_keeps_reading_east() {
    let (_d, path) = quad_schematic();
    let after = connect(&path, "XTAL", "2").await;
    assert_eq!(
        label_of(&after, "XTAL"),
        ("110.16 100 0".into(), "left bottom".into())
    );
}

/// eeschema never turns a pin-anchored label sideways, whichever way a
/// vertical pin faces — see `pin_label_rotation`.
#[tokio::test]
async fn vertical_pins_keep_their_label_horizontal() {
    let (_d, path) = quad_schematic();
    let after = connect(&path, "TOP", "3").await;
    assert_eq!(label_of(&after, "TOP").0, "100 89.84 0");
    let after = connect(&path, "BOTTOM", "4").await;
    assert_eq!(label_of(&after, "BOTTOM").0, "100 110.16 0");
}

/// Pins on one endpoint are already connected, so one label serves them
/// all; superimposed copies render as a smear.
#[tokio::test]
async fn stacked_pins_share_a_single_label() {
    let (_d, path) = quad_schematic();
    let result = handle_batch_connect_to_net(
        &json!({
            "schematic": path.display().to_string(),
            "net_name": "GND",
            "pins": [
                { "reference": "U1", "pin_number": "5" },
                { "reference": "U1", "pin_number": "6" }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
    // Both pins are reported connected — the second is not an error.
    assert_eq!(parsed["added_count"], 2);
    assert_eq!(parsed["errors"].as_array().unwrap().len(), 0);
    assert_eq!(parsed["added"][1]["deduplicated"], json!(true));

    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after.matches("(label \"GND\"").count(), 1, "{after}");
}

/// Re-running must not stack a second label on the first.
#[tokio::test]
async fn re_connecting_the_same_pin_adds_no_second_label() {
    let (_d, path) = quad_schematic();
    connect(&path, "SWDIO", "1").await;
    let after = connect(&path, "SWDIO", "1").await;
    assert_eq!(after.matches("(label \"SWDIO\"").count(), 1, "{after}");
}
