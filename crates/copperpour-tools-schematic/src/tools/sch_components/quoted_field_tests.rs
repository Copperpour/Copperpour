//! A new field whose name is wrapped in double quotes is refused; one that
//! already exists can still be edited and removed (#1780).

use super::*;
use crate::mcp::error::extract_error_kind;
use crate::tools::Standalone;
use copperpour_tool_api::test_support::{result_text, temp_file, test_ctx_arc};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// `Custom:IC` brings the field `"Lib PN"`. The placed U1 has `"Old PN"` on
/// one of its two units, both names with the quotes.
const SHEET: &str = r#"(kicad_sch
	(version 20250610)
	(generator "eeschema")
	(uuid "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
	(paper "A4")
	(lib_symbols
		(symbol "Custom:IC"
			(property "Reference" "U" (at 0 0 0))
			(property "Value" "IC" (at 0 0 0))
			(property "Datasheet" "~" (at 0 0 0))
			(property "Description" "" (at 0 0 0))
			(property "\"Lib PN\"" "L1" (at 0 0 0))
			(symbol "IC_1_1")
			(symbol "IC_2_1")
		)
	)
	(symbol
		(lib_id "Custom:IC")
		(at 50.8 50.8 0)
		(unit 1)
		(uuid "11111111-1111-4111-8111-111111111111")
		(property "Reference" "U1" (at 50.8 48.26 0))
		(property "Value" "IC" (at 50.8 53.34 0))
		(property "\"Old PN\"" "P1" (at 50.8 50.8 0))
		(instances (project "p" (path "/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee" (reference "U1") (unit 1))))
	)
	(symbol
		(lib_id "Custom:IC")
		(at 76.2 50.8 0)
		(unit 2)
		(uuid "22222222-2222-4222-8222-222222222222")
		(property "Reference" "U1" (at 76.2 48.26 0))
		(property "Value" "IC" (at 76.2 53.34 0))
		(instances (project "p" (path "/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee" (reference "U1") (unit 2))))
	)
	(sheet_instances (path "/" (page "1")))
)
"#;

fn sheet() -> (tempfile::TempDir, PathBuf) {
    temp_file("p.kicad_sch", SHEET)
}

async fn call(tool: &str, path: &Path, mut args: Value) -> CallToolResult {
    args["schematic"] = json!(path);
    let definition = tools::<Standalone>()
        .into_iter()
        .chain(crate::tools::sch_batch::tools())
        .find(|definition| definition.name == tool)
        .unwrap();
    (definition.handler)(&args, test_ctx_arc()).await.unwrap()
}

/// The arguments with which `tool` would set `fields` beside another change.
fn args(tool: &str, fields: Value) -> Value {
    match tool {
        "edit_schematic_component" => {
            json!({"reference": "U1", "value": "changed", "fields": fields})
        }
        "batch_edit_schematic_components" => json!({
            "create_missing": true,
            "edits": [
                {"reference": "U1", "value": "changed"},
                {"reference": "U1", "fields": fields}
            ]
        }),
        "add_schematic_component" => {
            json!({"lib_id": "Custom:IC", "x": 101.6, "y": 50.8, "reference": "U2", "fields": fields})
        }
        "batch_place_components" => json!({"components": [
            {"lib_id": "Custom:IC", "x": 101.6, "y": 50.8, "reference": "U2", "fields": fields}
        ]}),
        other => panic!("{other}"),
    }
}

const TOOLS: [&str; 4] = [
    "edit_schematic_component",
    "batch_edit_schematic_components",
    "add_schematic_component",
    "batch_place_components",
];

#[tokio::test]
async fn a_new_field_name_in_double_quotes_is_refused_and_nothing_is_written() {
    for tool in TOOLS {
        for (name, advice) in [
            (r#""LCSC Part""#, "pass 'LCSC Part' instead"),
            (r#"""LCSC Part"""#, "pass 'LCSC Part' instead"),
            (r#""""#, "would become part of the name"),
        ] {
            let (_dir, path) = sheet();
            let fields = json!({"MPN": "M1", name: "C25804"});
            let result = call(tool, &path, args(tool, fields)).await;
            assert!(result.is_error, "{tool}: {result:?}");
            assert_eq!(
                extract_error_kind(&result).as_deref(),
                Some("invalid_argument"),
                "{tool}: {result:?}"
            );
            let body = result_text(&result);
            assert!(body.contains("fields"), "{tool}: {body}");
            assert!(body.contains(advice), "{tool}: {body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET, "{tool}");
        }
    }
}

/// Quotes that do not wrap the whole name are the caller's own text.
#[tokio::test]
async fn other_quotes_in_a_new_field_name_are_kept() {
    for tool in TOOLS {
        for name in [r#""A" / "B""#, r#"Size 5""#, r#"""#] {
            let (_dir, path) = sheet();
            let result = call(tool, &path, args(tool, json!({ name: "x" }))).await;
            assert!(!result.is_error, "{tool} {name}: {result:?}");
            let saved = cse::Schematic::load(&path).unwrap();
            assert!(
                saved.symbols.iter().any(|s| s.property(name) == Some("x")),
                "{tool} {name}"
            );
        }
    }
}

#[tokio::test]
async fn an_existing_quoted_field_can_be_edited_and_removed() {
    let old = r#""Old PN""#;
    let values = |path: &Path| -> Vec<Option<String>> {
        let saved = cse::Schematic::load(path).unwrap();
        let placed = saved.symbols.iter();
        placed.map(|s| s.property(old).map(str::to_owned)).collect()
    };
    for tool in [
        "edit_schematic_component",
        "batch_edit_schematic_components",
    ] {
        let (_dir, path) = sheet();
        let result = call(tool, &path, args(tool, json!({ old: "P2" }))).await;
        assert!(!result.is_error, "{tool}: {result:?}");
        assert_eq!(
            values(&path),
            [Some("P2".to_owned()), Some("P2".to_owned())]
        );

        // Cleaning up: the value moves to the plain name.
        let result = call(
            "edit_schematic_component",
            &path,
            json!({"reference": "U1", "fields": {"Old PN": "P2"}, "remove_fields": [old]}),
        )
        .await;
        assert!(!result.is_error, "{result:?}");
        assert_eq!(values(&path), [None, None]);
    }
}

#[tokio::test]
async fn a_quoted_field_the_library_symbol_brings_can_be_set_on_placement() {
    let name = r#""Lib PN""#;
    for tool in ["add_schematic_component", "batch_place_components"] {
        let (_dir, path) = sheet();
        let result = call(tool, &path, args(tool, json!({ name: "L2" }))).await;
        assert!(!result.is_error, "{tool}: {result:?}");
        let saved = cse::Schematic::load(&path).unwrap();
        let placed = saved.symbols.by_reference("U2").unwrap();
        assert_eq!(placed.property(name), Some("L2"));
    }
}
