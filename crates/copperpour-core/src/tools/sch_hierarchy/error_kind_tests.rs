//! The hierarchy tools' refusals carry a typed `error.kind` (#741), with the
//! message callers already read kept as it was.
use super::instance_path_lifecycle_tests::{project, served};
use serde_json::{json, Value};
use std::path::Path;

/// Every file in the fixture project, by name, so a refusal can be shown
/// to have written nothing anywhere in it.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

enum Detail {
    Field(&'static str),
    /// The path the error names ends with this file name.
    Path(&'static str),
    /// `conflict`'s only path ends with this file name.
    Paths(&'static str),
}

#[tokio::test]
async fn hierarchy_refusals_are_typed_through_served_dispatch() {
    let (tmp, root) = project();
    let dir = tmp.path();
    let missing = dir.join("absent.kicad_sch");
    // One pin on Mid, so edit_sheet_pin reaches its no-fields check.
    let (failed, body) = served(
        "add_sheet_pin",
        json!({"schematic": root, "sheet_name": "Mid", "pin_name": "IN",
                   "pin_type": "input", "x": 10.0, "y": 10.0}),
    )
    .await;
    assert!(!failed, "{body}");
    let before = snapshot(dir);

    let cases: Vec<(&str, Value, &str, Detail, &str)> = vec![
        (
            "edit_sheet",
            json!({"schematic": root, "sheet_name": "Nope", "new_name": "X"}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "move_sheet",
            json!({"schematic": root, "sheet_name": "Nope", "x": 1.0, "y": 1.0}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "delete_sheet",
            json!({"schematic": root, "sheet_name": "Nope"}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "duplicate_sheet",
            json!({"schematic": root, "source_sheet_name": "Nope",
                       "new_sheet_name": "Copy", "new_file": "copy.kicad_sch"}),
            "invalid_argument",
            Detail::Field("source_sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "duplicate_sheet",
            json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Child", "new_file": "copy.kicad_sch"}),
            "invalid_argument",
            Detail::Field("new_sheet_name"),
            "Sheet named 'Child' already exists",
        ),
        (
            "duplicate_sheet",
            json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Copy", "new_file": "shared.kicad_sch"}),
            "conflict",
            Detail::Paths("shared.kicad_sch"),
            "'shared.kicad_sch' already exists",
        ),
        (
            "add_hierarchical_sheet",
            json!({"schematic": root, "sheet_file": "../up.kicad_sch",
                       "sheet_name": "Up"}),
            "invalid_argument",
            Detail::Field("sheet_file"),
            "sheet_file must be a relative .kicad_sch path without parent traversal",
        ),
        (
            "add_hierarchical_sheet",
            json!({"schematic": root, "sheet_file": "new.kicad_sch",
                       "sheet_name": "Mid"}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet named 'Mid' already exists in this schematic",
        ),
        (
            "edit_sheet",
            json!({"schematic": root, "sheet_name": "Mid"}),
            "invalid_argument",
            Detail::Field("fields"),
            "No fields to change",
        ),
        (
            "add_hierarchical_sheet",
            json!({"schematic": root, "sheet_file": "demo.kicad_sch",
                       "sheet_name": "Self"}),
            "invalid_argument",
            Detail::Field("sheet_file"),
            "A hierarchical sheet cannot reference its parent file",
        ),
        (
            "add_hierarchical_sheet",
            json!({"schematic": root, "sheet_file": "missing_dir/child.kicad_sch",
                       "sheet_name": "Sub"}),
            "invalid_argument",
            Detail::Field("sheet_file"),
            "The child sheet directory does not exist",
        ),
        (
            "duplicate_sheet",
            json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Copy", "new_file": "../escape.kicad_sch"}),
            "invalid_argument",
            Detail::Field("new_file"),
            "new_file must be a relative .kicad_sch path in an existing project directory",
        ),
        (
            "delete_sheet_pin",
            json!({"schematic": root, "sheet_name": "Mid", "pin_name": "NOPE"}),
            "invalid_argument",
            Detail::Field("pin_name"),
            "Pin 'NOPE' not found on sheet 'Mid'",
        ),
        (
            "import_sheet_pins",
            json!({"schematic": root, "sheet_name": "Nope"}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "add_sheet_pin",
            json!({"schematic": root, "sheet_name": "Nope", "pin_name": "IN2",
                       "pin_type": "input", "x": 10.0, "y": 10.0}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "edit_sheet_pin",
            json!({"schematic": root, "sheet_name": "Nope", "pin_name": "IN",
                       "new_name": "X"}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "add_sheet_pin",
            json!({"schematic": root, "sheet_name": "Mid", "pin_name": "IN",
                       "pin_type": "input", "x": 10.0, "y": 10.0}),
            "invalid_argument",
            Detail::Field("pin_name"),
            "Sheet 'Mid' already has a pin named 'IN'",
        ),
        (
            "edit_sheet_pin",
            json!({"schematic": root, "sheet_name": "Mid", "pin_name": "NOPE",
                       "new_name": "X"}),
            "invalid_argument",
            Detail::Field("pin_name"),
            "Pin 'NOPE' not found on sheet 'Mid'",
        ),
        (
            "edit_sheet_pin",
            json!({"schematic": root, "sheet_name": "Mid", "pin_name": "IN"}),
            "invalid_argument",
            Detail::Field("fields"),
            "No fields to change",
        ),
        (
            "delete_sheet_pin",
            json!({"schematic": root, "sheet_name": "Nope", "pin_name": "IN"}),
            "invalid_argument",
            Detail::Field("sheet_name"),
            "Sheet 'Nope' not found",
        ),
        (
            "get_sheet_hierarchy",
            json!({"schematic": missing}),
            "file_not_found",
            Detail::Path("absent.kicad_sch"),
            "not found",
        ),
        (
            "renumber_sheet_pages",
            json!({"schematic": missing}),
            "file_not_found",
            Detail::Path("absent.kicad_sch"),
            "not found",
        ),
        (
            "validate_sheet_pins",
            json!({"schematic": missing}),
            "file_not_found",
            Detail::Path("absent.kicad_sch"),
            "not found",
        ),
    ];

    for (tool, arguments, kind, detail, message) in cases {
        let (failed, body) = served(tool, arguments.clone()).await;
        let case = format!("{tool} {arguments}: {body}");
        assert!(failed, "{case}");
        assert_eq!(body["error"]["kind"], kind, "{case}");
        let shown = body["message"].as_str().unwrap_or_default();
        assert!(shown.contains(message), "{case}");
        match detail {
            Detail::Field(field) => {
                assert_eq!(body["error"]["field"], field, "{case}");
                assert_eq!(body["error"]["reason"], shown, "{case}");
            }
            Detail::Path(name) => {
                let path = body["error"]["path"].as_str().unwrap_or_default();
                assert!(path.ends_with(name), "{case}");
            }
            Detail::Paths(name) => {
                let paths = body["error"]["paths"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                assert_eq!(paths.len(), 1, "{case}");
                assert!(paths[0].as_str().unwrap().ends_with(name), "{case}");
            }
        }
        assert!(snapshot(dir) == before, "{case} must write nothing");
    }

    // Direct handler check for validate_pin_type (bypassing served enum schema validation)
    let res = super::validate_pin_type("sideways").unwrap_err();
    assert!(res.is_error);
    let text = match &res.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text,
        _ => panic!("expected text"),
    };
    let body: Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "pin_type", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Invalid pin_type 'sideways'"),
        "{body}"
    );
}
