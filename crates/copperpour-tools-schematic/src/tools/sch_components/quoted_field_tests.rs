//! A new field whose name is wrapped in double quotes is refused; one that
//! already exists can still be edited and removed (#1780).

// The environment lock must span the handler's `.await`.
#![allow(clippy::await_holding_lock)]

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

/// An empty KiCad profile while a test runs, so that a global library table on
/// this machine changes nothing.
struct EmptyProfile {
    previous: Option<std::ffi::OsString>,
    _config: tempfile::TempDir,
    _env: std::sync::MutexGuard<'static, ()>,
}

impl EmptyProfile {
    fn new() -> Self {
        let env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let config = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(config.path().join("10.0")).unwrap();
        let previous = std::env::var_os("KICAD_CONFIG_HOME");
        // SAFETY: `KICAD_ENV_LOCK` is held until this value is dropped.
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", config.path()) };
        Self {
            previous,
            _config: config,
            _env: env,
        }
    }
}

impl Drop for EmptyProfile {
    fn drop(&mut self) {
        match self.previous.take() {
            // SAFETY: the fields, and with them the lock, are dropped after this.
            Some(value) => unsafe { std::env::set_var("KICAD_CONFIG_HOME", value) },
            // SAFETY: as above.
            None => unsafe { std::env::remove_var("KICAD_CONFIG_HOME") },
        }
    }
}

async fn call(tool: &str, path: &Path, mut args: Value) -> CallToolResult {
    let _profile = EmptyProfile::new();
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
            // Not every tool takes these in `fields`, so none is suggested.
            (r#""DNP""#, "'DNP' is not a custom field"),
            (r#""Reference""#, "'Reference' is not a custom field"),
            (r#""value""#, "'value' is not a custom field"),
            (r#""Footprint""#, "'Footprint' is not a custom field"),
            (r#""Datasheet""#, "'Datasheet' is not a custom field"),
            (r#""Description""#, "'Description' is not a custom field"),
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

/// The refused entry's symbol is not left behind in the sheet that the other
/// entry's placement saves, unless it was there before.
#[tokio::test]
async fn a_refused_batch_entry_leaves_no_library_symbol_behind() {
    let (dir, path) = sheet();
    std::fs::write(
        dir.path().join("Extra.kicad_sym"),
        "(kicad_symbol_lib (version 20241209) (generator \"test\")\n  (symbol \"New\"\n    \
         (property \"Reference\" \"U\" (at 0 0 0))\n    (property \"Value\" \"New\" (at 0 0 0))\n    \
         (symbol \"New_1_1\")))\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("sym-lib-table"),
        "(sym_lib_table\n  (version 7)\n  (lib (name \"Extra\") (type \"KiCad\") \
         (uri \"${KIPRJMOD}/Extra.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("p.kicad_pro"), "{}").unwrap();
    let entry = |lib_id: &str, reference: &str, x: f64, name: &str| json!({"lib_id": lib_id, "x": x, "y": 50.8, "reference": reference, "fields": {name: "x"}});
    for (accepted, extra_is_embedded) in [("Custom:IC", false), ("Extra:New", true)] {
        std::fs::write(&path, SHEET).unwrap();
        let result = call(
            "batch_place_components",
            &path,
            json!({"components": [
                entry(accepted, "U2", 101.6, "MPN"),
                entry("Extra:New", "U3", 127.0, r#""MPN""#),
                entry("Custom:IC", "U4", 152.4, r#""MPN""#),
            ]}),
        )
        .await;
        let body = result_text(&result);
        assert!(body.contains("pass 'MPN' instead"), "{body}");
        let saved = cse::Schematic::load(&path).unwrap();
        assert!(saved.symbols.by_reference("U2").is_some(), "{body}");
        assert!(saved.symbols.by_reference("U3").is_none(), "{body}");
        assert!(saved.symbols.by_reference("U4").is_none(), "{body}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.contains(r#"(symbol "Extra:New""#), extra_is_embedded);
        assert!(text.contains(r#"(symbol "Custom:IC""#));
    }
}

/// Quotes that do not wrap the whole name are the caller's own text, and a
/// name without quotes is written as it is.
#[tokio::test]
async fn other_quotes_in_a_new_field_name_are_kept() {
    for tool in TOOLS {
        for name in ["LCSC Part", r#""A" / "B""#, r#"Size 5""#, r#"""#] {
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
