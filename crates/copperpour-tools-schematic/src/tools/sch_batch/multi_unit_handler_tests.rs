use super::*;
use crate::tools::{ServerConfig, ToolContext};
use copperpour_sexp::schematic::{SymbolInstance, extract_symbol_instances, read_schematic};
use std::io::Write;
use std::sync::Arc;

const ECC83: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch");

fn fixture_file() -> tempfile::NamedTempFile {
    let mut schematic = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
    schematic.write_all(ECC83.as_bytes()).unwrap();
    schematic.flush().unwrap();
    schematic
}

fn instances(path: &std::path::Path) -> Vec<SymbolInstance> {
    let (_, tree) = read_schematic(path).unwrap();
    extract_symbol_instances(&tree)
}

async fn call(
    path: &std::path::Path,
    tool: &str,
    mut args: serde_json::Value,
) -> serde_json::Value {
    args["schematic"] = json!(path.to_str().unwrap());
    let definition = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|tool_def| tool_def.name == tool)
        .unwrap();
    let context = ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(crate::router::ToolRouter::empty()),
    );
    let result = (definition.handler)(&args, Arc::new(context))
        .await
        .unwrap();
    assert!(!result.is_error, "{tool} failed: {result:?}");
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn bulk_move_moves_every_ecc83_unit_and_no_neighbor() {
    let schematic = fixture_file();
    let before = instances(schematic.path());
    let result = call(
        schematic.path(),
        "bulk_move_schematic_components",
        json!({ "references": ["U1"], "dx": 12.7, "dy": 2.54 }),
    )
    .await;
    assert_eq!(result["moved_count"], 1);
    assert_eq!(result["moved"][0]["units"], 3);

    let after = instances(schematic.path());
    for old in before.iter().filter(|instance| instance.reference == "U1") {
        let new = after
            .iter()
            .find(|instance| instance.uuid == old.uuid)
            .expect("every ECC83 unit remains placed");
        assert!((new.x - old.x - 12.7).abs() < 1e-9, "unit {} x", old.unit);
        assert!((new.y - old.y - 2.54).abs() < 1e-9, "unit {} y", old.unit);
    }
    let old_r1 = before
        .iter()
        .find(|instance| instance.reference == "R1")
        .unwrap();
    let new_r1 = after
        .iter()
        .find(|instance| instance.reference == "R1")
        .unwrap();
    assert_eq!((new_r1.x, new_r1.y), (old_r1.x, old_r1.y));
}

#[tokio::test]
async fn batch_edit_updates_every_ecc83_unit() {
    let schematic = fixture_file();
    let original_r1 = instances(schematic.path())
        .into_iter()
        .find(|instance| instance.reference == "R1")
        .unwrap()
        .value;
    let result = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "edits": [{
                "reference": "U1",
                "value": "ECC83-TEST",
                "footprint": "Package_DIP:DIP-9_W7.62mm"
            }]
        }),
    )
    .await;
    assert_eq!(result["updated_count"], 1);

    let after = instances(schematic.path());
    let units: Vec<_> = after
        .iter()
        .filter(|instance| instance.reference == "U1")
        .collect();
    assert_eq!(units.len(), 3);
    assert!(units.iter().all(|instance| instance.value == "ECC83-TEST"));
    assert!(
        units
            .iter()
            .all(|instance| instance.footprint == "Package_DIP:DIP-9_W7.62mm")
    );
    assert_eq!(
        after
            .iter()
            .find(|instance| instance.reference == "R1")
            .unwrap()
            .value,
        original_r1
    );
    assert_eq!(result["updated_unit_copies"], 6);
    assert_eq!(result["created_unit_copies"], 0);
    assert_eq!(result["updated"][0]["fields"][0]["updated_units"], 3);
    assert_eq!(result["updated"][0]["fields"][1]["updated_units"], 3);
}

#[tokio::test]
async fn batch_edit_updates_an_existing_private_field_without_create_missing() {
    let schematic = fixture_file();
    let fixture = include_str!(
        "../../../../copperpour-core/tests/fixtures/component_fields_kicad10.kicad_sch"
    );
    let private = r#"(property private "MPN" "MPN-679-U1""#;
    let before = fixture
        .replace(r#"(property "MPN" "MPN-679-U1""#, private)
        .replacen(
            r#"(property "Reference" "U1""#,
            "(property \"Reference\"\n\t\t\t\"U1\"",
            1,
        );
    let (start, end) = find_all_symbol_instance_blocks(&before, "U1")[0];
    let block = &before[start..end];
    let malformed = block.replacen("(at ", "(at bad-", 1);
    assert_ne!(malformed, block);
    let before = apply_edits(before, vec![SexpEdit::replace(start, end, malformed)]);
    assert_eq!(before.matches(private).count(), 3);
    std::fs::write(schematic.path(), &before).unwrap();

    let result = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({"edits": [{"reference": "U1", "fields": {"MPN": "NEW-PART"}}]}),
    )
    .await;
    assert_eq!(result["updated_unit_copies"], 3, "{result}");
    assert_eq!(result["created_unit_copies"], 0, "{result}");
    assert_eq!(
        std::fs::read_to_string(schematic.path()).unwrap(),
        before.replace(private, r#"(property private "MPN" "NEW-PART""#)
    );
}

#[tokio::test]
async fn batch_edit_missing_custom_field_is_opt_in_and_multi_unit_safe() {
    let schematic = fixture_file();
    let original = std::fs::read_to_string(schematic.path()).unwrap();
    let refused = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
        }),
    )
    .await;
    assert_eq!(refused["updated_count"], 0);
    assert_eq!(refused["created_unit_copies"], 0);
    assert_eq!(
        refused["errors"],
        json!(["Field 'Tolerance' not found on 'U1'"])
    );
    assert_eq!(std::fs::read_to_string(schematic.path()).unwrap(), original);

    let created = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "create_missing": true,
            "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
        }),
    )
    .await;
    assert_eq!(created["updated_count"], 1);
    assert_eq!(created["updated_unit_copies"], 0);
    assert_eq!(created["created_unit_copies"], 3);
    assert_eq!(
        created["updated"][0]["created_fields"],
        json!(["Tolerance"])
    );
    assert_eq!(created["updated"][0]["fields"][0]["created_units"], 3);
    let committed = std::fs::read_to_string(schematic.path()).unwrap();
    assert_eq!(
        committed.matches(r#"(property "Tolerance" "1%""#).count(),
        3
    );
    let units = instances(schematic.path())
        .into_iter()
        .filter(|instance| instance.reference == "U1")
        .collect::<Vec<_>>();
    let blocks = find_all_symbol_instance_blocks(&committed, "U1");
    for ((start, end), unit) in blocks.into_iter().zip(units) {
        let block = &committed[start..end];
        let property = &block[block.find(r#"(property "Tolerance""#).unwrap()..];
        assert!(
            property.contains(&format!("(at {} {} 0)", unit.x, unit.y)),
            "unit {} field was not anchored at its own placement",
            unit.unit
        );
    }

    let repeated = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "create_missing": true,
            "edits": [{"reference": "U1", "fields": {"Tolerance": "2%"}}]
        }),
    )
    .await;
    assert_eq!(repeated["updated_unit_copies"], 3);
    assert_eq!(repeated["created_unit_copies"], 0);
    let committed = std::fs::read_to_string(schematic.path()).unwrap();
    assert_eq!(
        committed.matches(r#"(property "Tolerance" "2%""#).count(),
        3
    );
    assert!(!committed.contains(r#"(property "Tolerance" "1%""#));
}

#[tokio::test]
async fn batch_edit_creates_escaped_fields_for_multiple_components() {
    let schematic = fixture_file();
    let result = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "create_missing": true,
            "edits": [
                {"reference": "U1", "fields": {
                    "Vendor Note": "line 1\n\"quoted\"\\path",
                    "Tolerance": "5%"
                }},
                {"reference": "R1", "fields": {"Tolerance": "1%"}}
            ]
        }),
    )
    .await;
    assert_eq!(result["updated_count"], 2);
    assert_eq!(result["created_unit_copies"], 7);
    assert_eq!(result["errors"], json!([]));
    let committed = std::fs::read_to_string(schematic.path()).unwrap();
    assert_eq!(
        committed.matches(r#"(property "Tolerance" "5%""#).count(),
        3
    );
    assert_eq!(
        committed.matches(r#"(property "Tolerance" "1%""#).count(),
        1
    );
    assert_eq!(
        committed
            .matches(r#"(property "Vendor Note" "line 1\n\"quoted\"\\path""#)
            .count(),
        3
    );
    read_schematic(schematic.path()).expect("escaped property remains valid KiCad syntax");
}

#[tokio::test]
async fn batch_edit_rejects_non_string_reference_and_duplicate_assignments() {
    let schematic = fixture_file();
    let original = std::fs::read_to_string(schematic.path()).unwrap();
    let result = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "create_missing": true,
            "edits": [
                {"reference": "U1", "fields": {
                    "Count": 3,
                    "Reference": "U99",
                    "Value": "first"
                }},
                {"reference": "U1", "value": "second"}
            ]
        }),
    )
    .await;
    assert_eq!(result["updated_count"], 1);
    assert_eq!(result["created_unit_copies"], 0);
    assert_eq!(result["updated_unit_copies"], 3);
    let errors = result["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|error| error.as_str().unwrap().contains("must have a string value"))
    );
    assert!(
        errors
            .iter()
            .any(|error| error.as_str().unwrap().contains("cannot be edited"))
    );
    assert!(
        errors
            .iter()
            .any(|error| error.as_str().unwrap().contains("Duplicate assignment"))
    );

    let committed = std::fs::read_to_string(schematic.path()).unwrap();
    assert_eq!(
        committed.matches(r#"(property "Reference" "U1""#).count(),
        3
    );
    assert_eq!(committed.matches(r#"(property "Value" "first""#).count(), 3);
    assert!(!committed.contains(r#"(property "Value" "second""#));
    assert_ne!(
        committed, original,
        "the valid first assignment still applies"
    );
}

#[tokio::test]
async fn batch_edit_repairs_a_partially_populated_multi_unit_field() {
    let schematic = fixture_file();
    call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "create_missing": true,
            "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
        }),
    )
    .await;

    let content = std::fs::read_to_string(schematic.path()).unwrap();
    let first_unit = find_all_symbol_instance_blocks(&content, "U1")[0];
    let relative = content[first_unit.0..first_unit.1]
        .find(r#"(property "Tolerance" "1%""#)
        .unwrap();
    let property_start = first_unit.0 + relative;
    let (_, property_end) = copperpour_sexp::writer::find_balanced_block(&content, property_start)
        .expect("the inserted property is balanced");
    let partial = apply_edits(
        content,
        vec![SexpEdit::delete(property_start, property_end)],
    );
    std::fs::write(schematic.path(), partial).unwrap();

    let repaired = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "create_missing": true,
            "edits": [{"reference": "U1", "fields": {"Tolerance": "2%"}}]
        }),
    )
    .await;
    assert_eq!(repaired["updated_unit_copies"], 2);
    assert_eq!(repaired["created_unit_copies"], 1);
    assert_eq!(repaired["updated"][0]["fields"][0]["updated_units"], 2);
    assert_eq!(repaired["updated"][0]["fields"][0]["created_units"], 1);
    let committed = std::fs::read_to_string(schematic.path()).unwrap();
    assert_eq!(
        committed.matches(r#"(property "Tolerance" "2%""#).count(),
        3
    );
}

#[tokio::test]
async fn batch_edit_preserves_crlf_when_creating_fields() {
    let mut schematic = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
    let crlf = ECC83.replace('\n', "\r\n");
    schematic.write_all(crlf.as_bytes()).unwrap();
    schematic.flush().unwrap();

    let result = call(
        schematic.path(),
        "batch_edit_schematic_components",
        json!({
            "create_missing": true,
            "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
        }),
    )
    .await;
    assert_eq!(result["created_unit_copies"], 3);
    let committed = std::fs::read_to_string(schematic.path()).unwrap();
    assert!(!committed.replace("\r\n", "").contains('\n'));
    assert_eq!(
        committed.matches("\r\n\t\t(property \"Tolerance\"").count(),
        3
    );
}

#[test]
fn batch_edit_candidate_refuses_a_concurrent_revision() {
    let schematic = fixture_file();
    let expected = read_consistent(schematic.path()).unwrap();
    let (candidate, counts) = set_property_value(&expected, "U1", "Tolerance", "1%", true).unwrap();
    assert_eq!(counts.added, 3);

    let external = format!("{expected}\n; external edit\n");
    std::fs::write(schematic.path(), &external).unwrap();
    let error = write_atomic_if_unchanged(schematic.path(), &expected, &candidate).unwrap_err();
    assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
    assert_eq!(std::fs::read_to_string(schematic.path()).unwrap(), external);
}

#[tokio::test]
async fn both_reference_delete_tools_remove_every_ecc83_unit() {
    for tool in ["batch_delete", "batch_delete_schematic_components"] {
        let schematic = fixture_file();
        let result = call(schematic.path(), tool, json!({ "references": ["U1"] })).await;
        assert_eq!(result["deleted_count"], 1, "{tool}: {result}");

        let after = instances(schematic.path());
        assert!(
            after.iter().all(|instance| instance.reference != "U1"),
            "{tool} left an ECC83 unit"
        );
        assert!(
            after.iter().any(|instance| instance.reference == "R1"),
            "{tool} removed a neighbor"
        );
        let content = std::fs::read_to_string(schematic.path()).unwrap();
        assert!(
            content.contains(r#"(symbol "ecc83-pp:ECC83""#),
            "{tool} removed the embedded library definition"
        );
    }
}
