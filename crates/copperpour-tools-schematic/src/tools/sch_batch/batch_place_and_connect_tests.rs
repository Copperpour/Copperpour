use super::*;
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
use std::sync::Arc;

/// A context whose `jlcpcb_db_path` setting names `db_path`, as a caller
/// configures the catalog: the placement tools take no path argument.
#[cfg(feature = "jlcpcb")]
fn ctx_with_catalog(db_path: &std::path::Path) -> ToolContext {
    ToolContext::new(
        ServerConfig {
            jlcpcb_db_path: Some(db_path.to_path_buf()),
            ..Default::default()
        },
        Arc::new(ToolRouter::empty()),
    )
}

fn test_ctx() -> ToolContext {
    ToolContext::new(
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

// Pre-seed lib_symbols so ensure_lib_symbol short-circuits without KiCad
// (precedent: sch_components.rs add_schematic_component_hides_power_reference).
const DEVICE_R: &str = "    (symbol \"Device:R\"\n      (property \"Reference\" \"R\" (at 0 0 0))\n      (property \"Value\" \"R\" (at 0 0 0))\n    )\n";
const DEVICE_WITH_DEFAULTS: &str = "    (symbol \"Device:WITH_DEFAULTS\"\n      (property \"Reference\" \"U\" (at 0 0 0))\n      (property \"Value\" \"Library Default\" (at 0 0 0))\n      (property \"Footprint\" \"Package_DIP:DIP-8_W7.62mm\" (at 0 0 0) hide)\n    )\n";

fn seeded_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("place.kicad_sch");
    std::fs::write(
            &path,
            format!(
                "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n{DEVICE_R}{DEVICE_WITH_DEFAULTS}  )\n)\n"
            ),
        )
        .unwrap();
    (dir, path)
}

#[tokio::test]
async fn batch_place_components_dedupes_lib_symbols() {
    let (_d, path) = seeded_schematic();
    let result = handle_batch_place_components(
        &json!({
            "schematic": path.display().to_string(),
            "components": [
                { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1" },
                { "lib_id": "Device:R", "x": 110.0, "y": 100.0, "reference": "R2" }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let sch = cse::Schematic::load(&path).unwrap();
    assert!(sch.symbols.by_reference("R1").is_some());
    assert!(sch.symbols.by_reference("R2").is_some());

    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        after.matches("(symbol \"Device:R\"").count(),
        1,
        "lib_symbols entry must not be duplicated: {after}"
    );
    assert!(
        !after
            .lines()
            .any(|line| line.ends_with(' ') || line.ends_with('\t')),
        "batch placement must not leave trailing whitespace: {after:?}"
    );
}

#[tokio::test]
async fn batch_place_components_carries_custom_fields_and_enriches_lcsc() {
    let (_d, path) = seeded_schematic();
    let result = handle_batch_place_components(
        &json!({
            "schematic": path.display().to_string(),
            "components": [
                {
                    "lib_id": "Device:R",
                    "x": 100.0,
                    "y": 100.0,
                    "reference": "R1",
                    "lcsc_id": "C12345",
                    "fields": { "Manufacturer": "Yageo", "Tolerance": "1%" }
                }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let sch = cse::Schematic::load(&path).unwrap();
    let r1 = sch.symbols.by_reference("R1").unwrap();
    assert_eq!(r1.property("LCSC"), Some("C12345"));
    assert_eq!(r1.property("Manufacturer"), Some("Yageo"));
    assert_eq!(r1.property("Tolerance"), Some("1%"));
}

/// Each placed entry with an LCSC number carries the catalog's report;
/// one without has none (#209).
#[tokio::test]
#[cfg(feature = "jlcpcb")]
async fn batch_place_components_reports_the_catalog_per_entry() {
    let (dir, path) = seeded_schematic();
    let db_path = dir.path().join("jlcpcb.db");
    std::fs::write(&db_path, "not a database").unwrap();
    let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1", "lcsc_id": "C12345" },
                    { "lib_id": "Device:R", "x": 110.0, "y": 100.0, "reference": "R2" }
                ]
            }),
            &ctx_with_catalog(&db_path),
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{result:?}");
    let body: serde_json::Value = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap()
        }
        other => panic!("expected text content, got {other:?}"),
    };
    let placed = body["placed"].as_array().expect("placed");
    assert_eq!(placed.len(), 2, "{body}");
    assert_eq!(placed[0]["lcsc_catalog"]["read"], false, "{body}");
    assert!(placed[0]["lcsc_catalog"]["reason"]
        .as_str()
        .unwrap()
        .starts_with("cannot read the catalog at "));
    assert!(placed[1].get("lcsc_catalog").is_none(), "{body}");
}

/// An entry without `reference` keeps the stock library prefix (#669).
// Holds the env guard across awaits on purpose; see the note on
// `sch_components::tests`.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn batch_place_without_reference_keeps_library_prefix() {
    let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
    let path = dir.path().join("prefix.kicad_sch");
    std::fs::write(&path, crate::tools::blank_schematic_template()).unwrap();
    let result = handle_batch_place_components(
        &json!({
            "schematic": path.display().to_string(),
            "components": [
                { "lib_id": "Device:R", "x": 101.6, "y": 101.6 },
                { "lib_id": "power:PWR_FLAG", "x": 127.0, "y": 101.6 }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    assert_eq!(
        crate::tools::placed_references(&path),
        vec![
            ("Device:R".into(), "R?".into(), vec!["R?".into()]),
            (
                "power:PWR_FLAG".into(),
                "#FLG?".into(),
                vec!["#FLG?".into()]
            ),
        ]
    );
}

/// By default each placed part is a compact entry; `verbose` restores the
/// full readback (#114).
#[tokio::test]
async fn batch_placement_is_compact_unless_verbose() {
    let place = |verbose: bool| {
        let (dir, path) = seeded_schematic();
        async move {
            let result = handle_batch_place_components(
                    &json!({
                        "schematic": path.display().to_string(),
                        "verbose": verbose,
                        "components": [
                            { "lib_id": "Device:WITH_DEFAULTS", "x": 100.0, "y": 100.0, "reference": "U1" }
                        ]
                    }),
                    &test_ctx(),
                )
                .await
                .unwrap();
            drop(dir);
            assert!(!result.is_error, "{result:?}");
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("expected JSON text")
            };
            (
                text.len(),
                serde_json::from_str::<serde_json::Value>(text).unwrap(),
            )
        }
    };
    let (compact_len, compact) = place(false).await;
    let entry = &compact["placed"][0];
    assert_eq!(entry["reference"], "U1");
    assert_eq!(entry["lib_id"], "Device:WITH_DEFAULTS");
    assert_eq!(entry["value"], "Library Default");
    assert!(entry["uuid"].is_string());
    for absent in ["fields", "units", "instance_paths", "added", "schematic"] {
        assert!(entry.get(absent).is_none(), "{absent} in {entry}");
    }
    assert_eq!(compact["placed_count"], 1);

    let (verbose_len, verbose) = place(true).await;
    assert!(verbose["placed"][0]["units"].is_array());
    assert!(
        compact_len * 2 < verbose_len,
        "compact {compact_len} B vs verbose {verbose_len} B"
    );
}

#[tokio::test]
async fn batch_placement_uses_library_fields_and_per_entry_overrides() {
    let (_d, path) = seeded_schematic();
    let result = handle_batch_place_components(
        &json!({
            "verbose": true,
            "schematic": path.display().to_string(),
            "components": [
                { "lib_id": "Device:WITH_DEFAULTS", "x": 100.0, "y": 100.0, "reference": "U1" },
                { "lib_id": "Device:WITH_DEFAULTS", "x": 120.0, "y": 100.0, "reference": "U2",
                  "value": "Explicit Value", "footprint": "Package_DIP:DIP-14_W7.62mm" }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected JSON text")
    };
    let response: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(response["placed"][0]["fields"]["Value"], "Library Default");
    assert_eq!(
        response["placed"][0]["fields"]["Footprint"],
        "Package_DIP:DIP-8_W7.62mm"
    );
    assert_eq!(response["placed"][1]["fields"]["Value"], "Explicit Value");
    assert_eq!(
        response["placed"][1]["fields"]["Footprint"],
        "Package_DIP:DIP-14_W7.62mm"
    );
}

#[tokio::test]
async fn batch_place_components_collects_per_item_errors() {
    let (_d, path) = seeded_schematic();
    let result = handle_batch_place_components(
        &json!({
            "schematic": path.display().to_string(),
            "components": [
                { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1" },
                { "lib_id": "Nonexistent_xyzzy:Foo", "x": 110.0, "y": 100.0, "reference": "R2" },
                { "lib_id": "Device:R", "x": 120.0, "y": 100.0, "reference": "R3" }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let body = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text"),
    };
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["placed_count"], 2);
    assert_eq!(parsed["errors"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["failures"][0]["index"], 1);
    assert_eq!(parsed["outcome"]["status"], "partial");
    assert_eq!(parsed["outcome"]["requested"], 3);
    assert_eq!(parsed["outcome"]["completed"], 2);
    assert_eq!(parsed["outcome"]["failed"], 1);
    assert_eq!(parsed["outcome"]["retry"]["scope"], "failed_items");
    assert_eq!(parsed["outcome"]["retry"]["item_indexes"], json!([1]));

    let sch = cse::Schematic::load(&path).unwrap();
    assert!(sch.symbols.by_reference("R1").is_some());
    assert!(sch.symbols.by_reference("R3").is_some());
    assert!(sch.symbols.by_reference("R2").is_none());
}

/// Per-component `mirror` reaches the file, and a misspelled axis refuses
/// only its own entry — the batch's other placements still land, as they
/// do for every other per-item problem here. Silently placing the third
/// symbol unmirrored would be the failure the argument exists to end
/// (#450).
#[tokio::test]
async fn batch_place_components_mirrors_per_component_and_refuses_a_bad_axis() {
    let (_d, path) = seeded_schematic();
    let result = handle_batch_place_components(
        &json!({
            "schematic": path.display().to_string(),
            "components": [
                { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1" },
                { "lib_id": "Device:R", "x": 110.0, "y": 100.0, "reference": "R2", "mirror": "y" },
                { "lib_id": "Device:R", "x": 120.0, "y": 100.0, "reference": "R3", "mirror": "Y" }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");
    let body = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text"),
    };
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["placed_count"], 2);
    assert_eq!(parsed["errors"].as_array().unwrap().len(), 1);

    let sch = cse::Schematic::load(&path).unwrap();
    assert!(sch.symbols.by_reference("R3").is_none());
    assert_eq!(
        sch.symbols.by_reference("R1").unwrap().mirror.as_deref(),
        None
    );
    assert_eq!(
        sch.symbols.by_reference("R2").unwrap().mirror.as_deref(),
        Some("y")
    );
}

#[tokio::test]
async fn batch_place_components_total_failure_sets_is_error() {
    let (_d, path) = seeded_schematic();
    let before = std::fs::read(&path).unwrap();
    let result = handle_batch_place_components(
        &json!({
            "schematic": path.display().to_string(),
            "components": [
                { "lib_id": "Nonexistent_xyzzy:Foo", "x": 100.0, "y": 100.0, "reference": "R1" }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error, "{result:?}");
    let body = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text,
        _ => panic!("expected text"),
    };
    let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(parsed["outcome"]["status"], "failed");
    assert_eq!(parsed["outcome"]["retry"]["scope"], "whole_request");
    assert_eq!(parsed["failures"][0]["kind"], "plan_blocked", "{parsed}");
    assert!(parsed.get("error").is_none(), "{parsed}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// Six single-pin instances of a synthetic part, positioned so that
/// connecting them by pin pairs produces a T-junction on the second pair.
/// R4's pin lies on the R1-R2 route, so a label `N` on R1 and R4 puts it on
/// R1's net already: without it, that route would join R4 (#887).
fn multi_point_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let pin_def = "\t\t\t(pin passive line (at 0 0 0) (length 0)\n\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t)\n";
    let lib_sym = format!("\t\t(symbol \"Test:PT\"\n{pin_def}\t\t)\n");
    let inst = |reference: &str, x: f64, y: f64, uuid: &str| {
        format!(
                "\t(symbol\n\t\t(lib_id \"Test:PT\")\n\t\t(at {x} {y} 0)\n\t\t(uuid \"{uuid}\")\n\t\t(property \"Reference\" \"{reference}\"\n\t\t\t(at {x} {y} 0)\n\t\t)\n\t)\n"
            )
    };
    let label = |x: f64, y: f64| format!("\t(label \"N\"\n\t\t(at {x} {y} 0)\n\t)\n");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("points.kicad_sch");
    std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20250610)\n\t(generator \"konnect\")\n\t(uuid \"3af69a4c-1faa-40bd-91dc-c4fc245c4cbd\")\n\t(lib_symbols\n{}\t)\n{}{}{}{}{}{}{}{})\n",
                lib_sym,
                label(100.0, 100.0),
                label(110.0, 100.0),
                inst("R1", 100.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000001"),
                inst("R2", 120.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000002"),
                inst("R3", 110.0, 80.0, "aaaaaaaa-0000-0000-0000-000000000003"),
                inst("R4", 110.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000004"),
                inst("R5", 200.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000005"),
                inst("R6", 220.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000006"),
            ),
        )
        .unwrap();
    (dir, path)
}

#[tokio::test]
async fn batch_connect_pins_dedupes_junction_and_collects_errors() {
    // R3-R4's wire T-lands on R1-R2's wire at (110, 100) -- without the
    // STEP 1 fix, processing the third connection re-detects that same
    // T-junction from the raw wire list and inserts a second dot.
    let (_d, path) = multi_point_schematic();
    let result = handle_batch_connect_pins(
        &json!({
            "schematic": path.display().to_string(),
            "connections": [
                { "ref1": "R1", "pin1": "1", "ref2": "R2", "pin2": "1" },
                { "ref1": "R3", "pin1": "1", "ref2": "R4", "pin2": "1" },
                { "ref1": "R5", "pin1": "1", "ref2": "R6", "pin2": "1" },
                { "ref1": "Rbad", "pin1": "1", "ref2": "R6", "pin2": "1" }
            ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{result:?}");

    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        after.matches("(junction").count(),
        1,
        "the T-junction at (110, 100) must not be re-inserted: {after}"
    );

    let body = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text"),
    };
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["connected_count"], 3);
    assert_eq!(parsed["errors"].as_array().unwrap().len(), 1);
}
