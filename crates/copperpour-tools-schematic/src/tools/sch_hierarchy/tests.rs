use super::*;
use crate::mcp::error::extract_error_kind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{ServerConfig, ToolContext};
use copperpour_schematic_editor as cse;
use copperpour_sexp::parse_sexp;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

fn test_ctx() -> ToolContext {
    let config = ServerConfig {
        kicad_cli: "kicad-cli".into(),
        kicad_binary: "kicad".into(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: false,
    };
    ToolContext::<crate::tools::Standalone>::new(
        config,
        Arc::new(crate::router::ToolRouter::empty()),
    )
}

fn blank_schematic(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    create_blank_schematic(&path).unwrap();
    path
}

#[tokio::test]
async fn create_schematic_writes_root_uuid() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fresh.kicad_sch");
    let ctx = test_ctx();

    let result = handle_create_schematic(&json!({ "path": path.display().to_string() }), &ctx)
        .await
        .unwrap();
    assert!(!result.is_error);

    let sch = cse::Schematic::load(&path).unwrap();
    assert!(
        sch.uuid.is_some(),
        "root (uuid ...) is required for KiCAD's netlister to resolve instance paths"
    );
}

#[tokio::test]
async fn create_schematic_defaults_to_a4() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fresh.kicad_sch");
    handle_create_schematic(&json!({ "path": path.display().to_string() }), &test_ctx())
        .await
        .unwrap();
    let out = std::fs::read_to_string(&path).unwrap();
    assert!(out.contains("(paper \"A4\")"), "got {out}");
}

#[tokio::test]
async fn create_schematic_honours_size_and_orientation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.kicad_sch");
    let result = handle_create_schematic(
        &json!({ "path": path.display().to_string(), "size": "A3", "portrait": true }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text")
    };
    // The dimensions are reported swapped for portrait, matching
    // set_schematic_page.
    assert!(text.contains("\"width_mm\":297"), "got {text}");
    assert!(text.contains("\"height_mm\":420"), "got {text}");

    let out = std::fs::read_to_string(&path).unwrap();
    assert!(out.contains("(paper \"A3\" portrait)"), "got {out}");
    // The orientation token has to survive cse's normalising rewrite:
    // KiCad rejects a `(paper …)` it cannot parse.
    assert_eq!(
        cse::Schematic::load(&path).unwrap().paper.as_deref(),
        Some("A3")
    );
}

#[tokio::test]
async fn create_schematic_refuses_an_unknown_size_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nope.kicad_sch");
    let result = handle_create_schematic(
        &json!({ "path": path.display().to_string(), "size": "A9" }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error);
    assert!(!path.exists(), "a rejected size must leave no file behind");
}

#[tokio::test]
async fn add_hierarchical_sheet_creates_child_file_and_links_it() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();

    let args = json!({
        "schematic": root.display().to_string(),
        "sheet_file": "power.kicad_sch",
        "sheet_name": "Power Supply",
        "x": 20.0, "y": 20.0
    });
    let result = handle_add_hierarchical_sheet(&args, &ctx).await.unwrap();
    assert!(!result.is_error);

    assert!(tmp.path().join("power.kicad_sch").exists());
    let parent = cse::Schematic::load(&root).unwrap();
    assert_eq!(parent.sheets.len(), 1);
    assert_eq!(
        parent.sheets.by_name("Power Supply").unwrap().file(),
        "power.kicad_sch"
    );
    // Pages are stored under the default project name (the file stem) at
    // the parent's "/<root-uuid>" instance path.
    assert_eq!(
        parent.sheets.by_name("Power Supply").unwrap().page("root"),
        Some("2")
    );
    let source = std::fs::read_to_string(&root).unwrap();
    let tree = parse_sexp(&source).unwrap();
    let root_instance = tree
        .find("sheet_instances")
        .and_then(|instances| instances.find("path"))
        .expect("a hierarchical root needs its canonical page-1 instance");
    assert_eq!(
        root_instance.get(1).and_then(|value| value.as_str()),
        Some("/")
    );
    assert_eq!(
        root_instance
            .find("page")
            .and_then(|page| page.get(1))
            .and_then(|value| value.as_str()),
        Some("1")
    );
    assert_eq!(tree.find_str("embedded_fonts"), Some("no"));
}

#[test]
fn hierarchy_root_footer_is_idempotent() {
    let source = crate::tools::blank_schematic_template();
    let once = ensure_hierarchy_root_footer(&source).unwrap();
    let twice = ensure_hierarchy_root_footer(&once).unwrap();

    assert_eq!(twice, once, "existing footer records must be preserved");
    // Laid out as KiCad saves the two records.
    assert!(
        once.ends_with(
            "\n\t(sheet_instances\n\t\t(path \"/\"\n\t\t\t(page \"1\")\n\t\t)\n\t)\n\t(embedded_fonts no)\n)\n"
        ),
        "{once}"
    );
    assert_eq!(once.matches("(sheet_instances").count(), 1);
    assert_eq!(once.matches("(embedded_fonts no)").count(), 1);
}

/// A CRLF root that lacks its uuid and footer takes them in CRLF (#1513).
#[test]
fn root_records_go_into_a_crlf_root_as_crlf() {
    use crate::test_support::{breaks_other_than_crlf, crlf};
    let source = crlf(
        "(kicad_sch\n\t(version 20250114)\n\t(generator \"eeschema\")\n\t(paper \"A4\")\n\t(lib_symbols)\n)\n",
    );
    let (with_uuid, uuid) = super::sheet_files::ensure_source_root_uuid(&source).unwrap();
    assert!(
        with_uuid.contains(&format!("(uuid \"{uuid}\")")),
        "{with_uuid}"
    );
    assert_eq!(breaks_other_than_crlf(&with_uuid), 0, "{with_uuid:?}");
    let footed = ensure_hierarchy_root_footer(&with_uuid).unwrap();
    assert_eq!(footed.matches("(sheet_instances").count(), 1);
    assert_eq!(footed.matches("(embedded_fonts no)").count(), 1);
    assert_eq!(breaks_other_than_crlf(&footed), 0, "{footed:?}");
}

use copperpour_tool_api::test_support::result_json;

async fn sheet_at(
    tmp: &TempDir,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    x: f64,
    y: f64,
) -> PathBuf {
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let args = json!({
        "schematic": root.display().to_string(),
        "sheet_file": "power.kicad_sch",
        "sheet_name": "Power",
        "x": x, "y": y
    });
    handle_add_hierarchical_sheet(&args, ctx).await.unwrap();
    root
}

#[tokio::test]
async fn edit_sheet_accepts_the_position_the_sheet_already_has() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
    let before = std::fs::read_to_string(&root).unwrap();

    let args = json!({
        "schematic": root.display().to_string(),
        "sheet_name": "Power",
        "x": 20.0, "y": 20.0
    });
    let result = handle_edit_sheet(&args, &ctx).await.unwrap();

    assert!(!result.is_error, "an idempotent edit is not an error");
    let body = result_json(&result);
    assert_eq!(body["changed"], json!(false));
    assert_eq!(body["changed_fields"], json!([]));
    assert_eq!(body["requested_fields"], json!(["position"]));
    assert_eq!(
        std::fs::read_to_string(&root).unwrap(),
        before,
        "a no-op edit leaves the file alone"
    );
}

#[tokio::test]
async fn direct_sheet_handlers_refuse_non_positive_sizes_without_writing() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
    let before = std::fs::read_to_string(&root).unwrap();

    let edited = handle_edit_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power",
            "width": 80.0,
            "height": -20.0
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(edited.is_error);
    let body = result_json(&edited);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "height");
    assert_eq!(std::fs::read_to_string(&root).unwrap(), before);

    let child = tmp.path().join("invalid-size.kicad_sch");
    let added = handle_add_hierarchical_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "sheet_file": "invalid-size.kicad_sch",
            "width": 0.0,
            "height": 50.0
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(added.is_error);
    let body = result_json(&added);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "width");
    assert_eq!(std::fs::read_to_string(&root).unwrap(), before);
    assert!(!child.exists());
}

/// `tests/fixtures/sheet_fields_kicad10`: one sheet file placed four
/// times, as KiCad's multichannel pattern places it. `CH1` hides its file
/// field, `CH2` both fields, `CH3` and `CH4` hide none. Copied beside no
/// project file.
fn fields_fixture(tmp: &TempDir) -> (PathBuf, String) {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures/sheet_fields_kicad10");
    for name in ["sheet_fields.kicad_sch", "channel.kicad_sch"] {
        std::fs::copy(dir.join(name), tmp.path().join(name)).unwrap();
    }
    let root = tmp.path().join("sheet_fields.kicad_sch");
    let text = std::fs::read_to_string(&root).unwrap();
    (root, text)
}

/// The lines KiCad writes for a field it hides, between its `(at …)` and
/// its `(show_name …)`.
const HIDDEN_FILE_FIELD: &str = "(at 150 55.635 0)\n\t\t\t(hide yes)\n\t\t\t(show_name no)";

/// The text of each `(sheet …)` block of a root sheet, with the file's
/// head first and the tail on the last.
fn blocks(text: &str) -> Vec<&str> {
    text.split("\n\t(sheet\n").collect()
}

/// The sheet named `sheet`'s block of `after`, once every other block of it
/// is found to be as it was in `before`. `edit_sheet` writes back the one
/// sheet it edits, so that block alone may differ.
fn only_block_changed<'a>(before: &str, after: &'a str, sheet: &str) -> &'a str {
    let marker = format!("(property \"Sheetname\" \"{sheet}\"");
    let (before, after_blocks) = (blocks(before), blocks(after));
    assert_eq!(before.len(), after_blocks.len());
    let mut edited = None;
    for (was, now) in before.iter().zip(&after_blocks) {
        if now.contains(&marker) {
            edited = Some(*now);
        } else {
            assert_eq!(was, now, "a block other than {sheet}'s changed");
        }
    }
    edited.expect("the edited sheet is still in the file")
}

async fn edit_fields(root: &Path, sheet: &str, extra: Value) -> CallToolResult {
    let mut args = json!({
        "schematic": root.display().to_string(),
        "sheet_name": sheet,
    });
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    handle_edit_sheet(&args, &test_ctx()).await.unwrap()
}

#[tokio::test]
async fn edit_sheet_hides_a_field_and_no_other_sheet_changes() {
    let tmp = TempDir::new().unwrap();
    let (root, fixture) = fields_fixture(&tmp);

    let result = edit_fields(&root, "CH3", json!({ "hide_file": true })).await;

    assert!(!result.is_error, "{:?}", result_json(&result));
    let body = result_json(&result);
    assert_eq!(body["changed"], json!(true));
    assert_eq!(body["changed_fields"], json!(["hide_file"]));
    assert_eq!(body["requested_fields"], json!(["hide_file"]));
    assert_eq!(body["sheet"]["hide_file"], json!(true));
    assert_eq!(body["sheet"]["hide_name"], json!(false));
    let saved = std::fs::read_to_string(&root).unwrap();
    let edited = only_block_changed(&fixture, &saved, "CH3");
    assert!(edited.contains(HIDDEN_FILE_FIELD), "{edited}");
    assert_eq!(edited.matches("(hide yes)").count(), 1, "{edited}");
}

#[tokio::test]
async fn edit_sheet_shows_a_hidden_field() {
    let tmp = TempDir::new().unwrap();
    let (root, fixture) = fields_fixture(&tmp);

    let result = edit_fields(
        &root,
        "CH2",
        json!({ "hide_name": false, "hide_file": false }),
    )
    .await;

    assert!(!result.is_error, "{:?}", result_json(&result));
    let body = result_json(&result);
    assert_eq!(body["changed_fields"], json!(["hide_name", "hide_file"]));
    assert_eq!(body["sheet"]["hide_name"], json!(false));
    assert_eq!(body["sheet"]["hide_file"], json!(false));
    let saved = std::fs::read_to_string(&root).unwrap();
    let edited = only_block_changed(&fixture, &saved, "CH2");
    assert!(!edited.contains("hide"), "{edited}");
}

#[tokio::test]
async fn edit_sheet_leaves_the_placements_that_share_a_file_as_they_are() {
    let tmp = TempDir::new().unwrap();
    let (root, fixture) = fields_fixture(&tmp);

    let result = edit_fields(
        &root,
        "CH4",
        json!({ "hide_name": true, "hide_file": true }),
    )
    .await;

    let body = result_json(&result);
    assert_eq!(body["sheet"]["hide_name"], json!(true));
    assert_eq!(body["sheet"]["hide_file"], json!(true));
    let saved = cse::Schematic::load(&root).unwrap();
    let hidden = |name: &str| {
        let sheet = saved.sheets.by_name(name).unwrap();
        (
            sheet.property_hidden("Sheetname").unwrap(),
            sheet.property_hidden("Sheetfile").unwrap(),
        )
    };
    assert_eq!(hidden("CH1"), (false, true));
    assert_eq!(hidden("CH2"), (true, true));
    assert_eq!(hidden("CH3"), (false, false));
    assert_eq!(hidden("CH4"), (true, true));
    // The other placements, read as bytes rather than through the flag.
    only_block_changed(&fixture, &std::fs::read_to_string(&root).unwrap(), "CH4");
}

/// Through the served dispatch: the arguments as the schema declares them,
/// and an explicit `null`, which the schema check refuses before the
/// handler runs.
#[tokio::test]
async fn served_edit_sheet_hides_a_field_and_refuses_a_null() {
    let tmp = TempDir::new().unwrap();
    let (root, fixture) = fields_fixture(&tmp);
    let call = |extra: Value| {
        let mut args = json!({ "schematic": root.display().to_string(), "sheet_name": "CH3" });
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        super::instance_path_lifecycle_tests::served("edit_sheet", args)
    };

    let (refused, body) = call(json!({ "hide_file": null })).await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(std::fs::read_to_string(&root).unwrap(), fixture);

    let (refused, body) = call(json!({ "hide_file": true })).await;
    assert!(!refused, "{body}");
    assert_eq!(body["changed_fields"], json!(["hide_file"]));
    assert_eq!(body["sheet"]["hide_file"], json!(true));
    let saved = std::fs::read_to_string(&root).unwrap();
    assert!(only_block_changed(&fixture, &saved, "CH3").contains(HIDDEN_FILE_FIELD));
}

#[tokio::test]
async fn edit_sheet_restating_a_field_visibility_writes_nothing() {
    let tmp = TempDir::new().unwrap();
    let (root, fixture) = fields_fixture(&tmp);

    let hidden = edit_fields(&root, "CH1", json!({ "hide_file": true })).await;
    let shown = edit_fields(&root, "CH1", json!({ "hide_name": false })).await;

    for result in [&hidden, &shown] {
        assert!(!result.is_error);
        let body = result_json(result);
        assert_eq!(body["changed"], json!(false));
        assert_eq!(body["changed_fields"], json!([]));
    }
    assert_eq!(
        result_json(&hidden)["requested_fields"],
        json!(["hide_file"])
    );
    assert_eq!(
        result_json(&shown)["requested_fields"],
        json!(["hide_name"])
    );
    assert_eq!(std::fs::read_to_string(&root).unwrap(), fixture);
}

#[tokio::test]
async fn edit_sheet_refuses_a_visibility_that_is_not_a_boolean() {
    let tmp = TempDir::new().unwrap();
    let (root, fixture) = fields_fixture(&tmp);

    for (field, value) in [("hide_name", json!("yes")), ("hide_file", json!(1))] {
        let result = edit_fields(&root, "CH3", json!({ field: value })).await;
        assert!(result.is_error);
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], field);
    }
    assert_eq!(std::fs::read_to_string(&root).unwrap(), fixture);
}

/// KiCad never writes a sheet without its `Sheetfile` field, so this sheet
/// is the fixture's with that one property cut out.
#[tokio::test]
async fn edit_sheet_refuses_to_hide_a_field_the_sheet_lacks() {
    let tmp = TempDir::new().unwrap();
    let (root, fixture) = fields_fixture(&tmp);
    let start = fixture.find("\t\t(property \"Sheetfile\"").unwrap();
    let end = start + fixture[start..].find("\t\t(instances").unwrap();
    let cut = format!("{}{}", &fixture[..start], &fixture[end..]);
    std::fs::write(&root, &cut).unwrap();

    // The first sheet left without its file field is `CH3`.
    let result = edit_fields(&root, "CH3", json!({ "hide_file": true })).await;

    assert!(result.is_error);
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], root.display().to_string(), "{body}");
    assert_eq!(body["message"], "Sheet 'CH3' has no Sheetfile field");
    assert_eq!(std::fs::read_to_string(&root).unwrap(), cut);
}

#[tokio::test]
async fn edit_sheet_reports_only_the_fields_that_differ() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;

    // Position is restated, the name is genuinely new.
    let args = json!({
        "schematic": root.display().to_string(),
        "sheet_name": "Power",
        "new_name": "Power Supply",
        "x": 20.0, "y": 20.0
    });
    let result = handle_edit_sheet(&args, &ctx).await.unwrap();

    assert!(!result.is_error);
    let body = result_json(&result);
    assert_eq!(body["changed"], json!(true));
    assert_eq!(body["changed_fields"], json!(["name"]));
    assert_eq!(body["requested_fields"], json!(["name", "position"]));
}

#[tokio::test]
async fn move_sheet_accepts_the_position_the_sheet_already_has() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;

    let args = json!({
        "schematic": root.display().to_string(),
        "sheet_name": "Power",
        "x": 20.0, "y": 20.0
    });
    let result = handle_move_sheet(&args, &ctx).await.unwrap();

    assert!(!result.is_error, "an idempotent move is not an error");
    assert_eq!(result_json(&result)["changed"], json!(false));
}

#[tokio::test]
async fn edit_sheet_is_idempotent_on_a_sheet_copperpour_already_wrote() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
    let move_it = json!({
        "schematic": root.display().to_string(),
        "sheet_name": "Power",
        "x": 30.0, "y": 30.0
    });

    // The first edit rewrites the sheet in Copperpour's own serialisation, so
    // the block round-trips byte-for-byte from here on. That is the state
    // in which the reported error appeared.
    let first = handle_edit_sheet(&move_it, &ctx).await.unwrap();
    assert!(!first.is_error);
    assert_eq!(result_json(&first)["changed"], json!(true));
    let settled = std::fs::read_to_string(&root).unwrap();

    let second = handle_edit_sheet(&move_it, &ctx).await.unwrap();

    assert!(
        !second.is_error,
        "re-asserting the current position must not error"
    );
    assert_eq!(result_json(&second)["changed"], json!(false));
    assert_eq!(std::fs::read_to_string(&root).unwrap(), settled);
}

#[tokio::test]
async fn edit_sheet_pin_accepts_the_position_the_pin_already_has() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
    let add = json!({
        "schematic": root.display().to_string(),
        "sheet_name": "Power",
        "pin_name": "VCC",
        "pin_type": "input",
        "x": 20.0, "y": 25.0
    });
    handle_add_sheet_pin(&add, &ctx).await.unwrap();

    let restate = json!({
        "schematic": root.display().to_string(),
        "sheet_name": "Power",
        "pin_name": "VCC",
        "x": 20.0, "y": 25.0
    });
    handle_edit_sheet_pin(&restate, &ctx).await.unwrap();
    let result = handle_edit_sheet_pin(&restate, &ctx).await.unwrap();

    // This handler does no field pre-comparison; it reaches the command
    // layer with an identical block and relies on the no-op being legal.
    assert!(
        !result.is_error,
        "the relaxed command layer covers callers that do not pre-compare"
    );
}

#[tokio::test]
async fn edit_sheet_still_rejects_a_call_with_no_fields() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;

    let args = json!({
        "schematic": root.display().to_string(),
        "sheet_name": "Power"
    });
    let result = handle_edit_sheet(&args, &ctx).await.unwrap();

    assert!(result.is_error, "asking for nothing is still an error");
}

#[tokio::test]
async fn add_hierarchical_sheet_rejects_duplicate_name() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();

    let args = json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" });
    handle_add_hierarchical_sheet(&args, &ctx).await.unwrap();

    let args2 = json!({ "schematic": root.display().to_string(), "sheet_file": "b.kicad_sch", "sheet_name": "A" });
    let result = handle_add_hierarchical_sheet(&args2, &ctx).await.unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn second_sheet_gets_next_free_page() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();

    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "b.kicad_sch", "sheet_name": "B" }),
            &ctx,
        )
        .await
        .unwrap();

    let parent = cse::Schematic::load(&root).unwrap();
    assert_eq!(parent.sheets.by_name("A").unwrap().page("root"), Some("2"));
    assert_eq!(parent.sheets.by_name("B").unwrap().page("root"), Some("3"));
}

#[tokio::test]
async fn edit_sheet_renames_and_resizes() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_edit_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "new_name": "Renamed", "width": 100.0, "height": 60.0 }),
            &ctx,
        )
        .await
        .unwrap();
    assert!(!result.is_error);

    let parent = cse::Schematic::load(&root).unwrap();
    assert!(parent.sheets.by_name("A").is_none());
    let renamed = parent.sheets.by_name("Renamed").unwrap();
    assert_eq!(renamed.width, 100.0);
    assert_eq!(renamed.height, 60.0);
}

#[tokio::test]
async fn edit_sheet_with_no_fields_errors() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_edit_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn move_sheet_updates_position_only() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A", "x": 10.0, "y": 10.0 }),
            &ctx,
        )
        .await
        .unwrap();

    handle_move_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "x": 99.0, "y": 88.0 }),
            &ctx,
        )
        .await
        .unwrap();

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    assert_eq!(sheet.position(), (99.0, 88.0));
}

#[tokio::test]
async fn delete_sheet_removes_reference_but_keeps_child_file() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_delete_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let parent = cse::Schematic::load(&root).unwrap();
    assert!(parent.sheets.is_empty());
    assert!(tmp.path().join("a.kicad_sch").exists());
}

#[tokio::test]
async fn delete_sheet_not_found_errors() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    let result = handle_delete_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "Nope" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn duplicate_sheet_copies_file_independently() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "amp.kicad_sch", "sheet_name": "Amp1", "x": 10.0, "y": 10.0 }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_duplicate_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "source_sheet_name": "Amp1",
            "new_sheet_name": "Amp2",
            "new_file": "amp2.kicad_sch"
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error);
    assert!(tmp.path().join("amp2.kicad_sch").exists());

    let parent = cse::Schematic::load(&root).unwrap();
    assert_eq!(parent.sheets.len(), 2);
    let amp2 = parent.sheets.by_name("Amp2").unwrap();
    assert_eq!(amp2.file(), "amp2.kicad_sch");
    assert_eq!(amp2.position(), (30.0, 30.0)); // offset from source (10,10)

    // Independent files: the two schematics have different internal UUIDs.
    let sch1 = cse::Schematic::load(tmp.path().join("amp.kicad_sch")).unwrap();
    let sch2 = cse::Schematic::load(tmp.path().join("amp2.kicad_sch")).unwrap();
    assert_ne!(sch1.uuid, sch2.uuid);
}

fn declared_uuids(source: &str) -> HashSet<String> {
    const DECLARATION: &str = "(uuid \"";
    let mut found = HashSet::new();
    let mut rest = source;
    while let Some(at) = rest.find(DECLARATION) {
        let body = &rest[at + DECLARATION.len()..];
        let Some(end) = body.find('"') else { break };
        found.insert(body[..end].to_owned());
        rest = &body[end + 1..];
    }
    found
}

#[test]
fn regenerating_uuids_replaces_declarations_and_the_paths_that_name_them() {
    let source = r#"(kicad_sch
  (symbol (lib_id "Device:R") (uuid "sym-a")
    (instances (project "demo" (path "/root-a/sym-a" (reference "R1"))))
  )
  (text "see sym-a in the notes" (uuid "text-a"))
  (sheet_instances (path "/root-a" (page "2")))
)
"#;

    let out = regenerate_item_uuids(source);

    let before = declared_uuids(source);
    let after = declared_uuids(&out);
    assert_eq!(before.len(), 2, "fixture declares two UUIDs");
    assert_eq!(after.len(), 2, "the copy declares two UUIDs");
    assert!(
        before.is_disjoint(&after),
        "every declaration must change: {before:?} vs {after:?}"
    );

    // The instance path naming the renamed symbol follows it.
    let new_symbol = out
        .split_once("(uuid \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(id, _)| id.to_owned())
        .expect("symbol uuid present");
    assert!(
        out.contains(&format!("(path \"/root-a/{new_symbol}\"")),
        "the path must follow the renamed item:\n{out}"
    );

    // Strings that are not declared UUIDs are left alone — including a
    // sentence that merely contains one, and "root-a", which is a path
    // segment but was never declared here.
    assert!(out.contains("(project \"demo\""), "{out}");
    assert!(out.contains("(reference \"R1\")"), "{out}");
    assert!(out.contains("(lib_id \"Device:R\")"), "{out}");
    assert!(
        out.contains("\"see sym-a in the notes\""),
        "text content must survive verbatim:\n{out}"
    );
    assert!(out.contains("(path \"/root-a\" (page \"2\"))"), "{out}");
}

#[test]
fn regenerating_uuids_leaves_a_document_without_any_alone() {
    let source = "(kicad_sch\n  (lib_symbols)\n)\n";
    assert_eq!(regenerate_item_uuids(source), source);
}

/// The scan walks every quoted string in the file, so an escaped quote
/// inside text content must not shift it out of step — a bug there
/// corrupts the whole document, not just the annotation.
#[test]
fn regenerating_uuids_survives_escaped_quotes_in_text() {
    let source = r#"(kicad_sch
  (text "a \"b\" c" (uuid "text-a"))
  (generator "copperpour")
)
"#;

    let out = regenerate_item_uuids(source);

    assert!(
        out.contains("(generator \"copperpour\")"),
        "a later string was corrupted by the escape:\n{out}"
    );
    assert!(out.contains(r#""a \"b\" c""#), "{out}");
    assert!(!out.contains("text-a"), "{out}");
}

/// The report: `add_schematic_text` then `duplicate_sheet` leaves both
/// sheets carrying the same text UUID.
#[tokio::test]
async fn duplicate_sheet_gives_the_copy_its_own_item_uuids() {
    const SOURCE_TEXT_UUID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "sheet_file": "amp.kicad_sch",
            "sheet_name": "Amp1",
            "x": 10.0, "y": 10.0
        }),
        &ctx,
    )
    .await
    .unwrap();

    // An annotation in the child, shaped as add_schematic_text writes one.
    let child = tmp.path().join("amp.kicad_sch");
    let content = std::fs::read_to_string(&child).unwrap();
    let cut = content.rfind(')').unwrap();
    let block = format!(
        "\n  (text \"NOTE\"\n    (at 10 10 0)\n    \
             (effects (font (size 1.27 1.27)) (justify left bottom))\n    \
             (uuid \"{SOURCE_TEXT_UUID}\")\n  )\n"
    );
    std::fs::write(
        &child,
        format!("{}{}{}", &content[..cut], block, &content[cut..]),
    )
    .unwrap();

    let result = handle_duplicate_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "source_sheet_name": "Amp1",
            "new_sheet_name": "Amp2",
            "new_file": "amp2.kicad_sch"
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let source_ids = declared_uuids(&std::fs::read_to_string(&child).unwrap());
    let copy_ids =
        declared_uuids(&std::fs::read_to_string(tmp.path().join("amp2.kicad_sch")).unwrap());

    assert!(
        source_ids.contains(SOURCE_TEXT_UUID),
        "the source keeps its own annotation"
    );
    assert!(
        !copy_ids.contains(SOURCE_TEXT_UUID),
        "the copy kept the source's text UUID"
    );
    assert!(
        source_ids.is_disjoint(&copy_ids),
        "no UUID may be shared between a sheet and its copy:\n{source_ids:?}\n{copy_ids:?}"
    );
    assert_eq!(
        source_ids.len(),
        copy_ids.len(),
        "same items, new identities"
    );
}

#[tokio::test]
async fn duplicate_sheet_refuses_to_overwrite_existing_file() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
    // A second, unrelated sheet already occupies "b.kicad_sch".
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "b.kicad_sch", "sheet_name": "B" }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_duplicate_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "source_sheet_name": "A",
            "new_sheet_name": "A-copy",
            "new_file": "b.kicad_sch"
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn get_sheet_hierarchy_returns_nested_tree() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "mid.kicad_sch", "sheet_name": "Mid" }),
            &ctx,
        )
        .await
        .unwrap();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": tmp.path().join("mid.kicad_sch").display().to_string(), "sheet_file": "leaf.kicad_sch", "sheet_name": "Leaf" }),
            &ctx,
        )
        .await
        .unwrap();

    let result =
        handle_get_sheet_hierarchy(&json!({ "schematic": root.display().to_string() }), &ctx)
            .await
            .unwrap();
    assert!(!result.is_error);

    let text = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    let tree: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(tree["children"][0]["name"], "Mid");
    assert_eq!(tree["children"][0]["children"][0]["name"], "Leaf");
}

#[tokio::test]
async fn get_sheet_hierarchy_reports_missing_child_file() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "gone.kicad_sch", "sheet_name": "Gone" }),
            &ctx,
        )
        .await
        .unwrap();
    std::fs::remove_file(tmp.path().join("gone.kicad_sch")).unwrap();

    let result =
        handle_get_sheet_hierarchy(&json!({ "schematic": root.display().to_string() }), &ctx)
            .await
            .unwrap();
    let text = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    let tree: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(tree["children"][0]["error"], "child file not found on disk");
}

#[tokio::test]
async fn renumber_sheet_pages_closes_gap_after_delete() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    for (file, name) in [
        ("a.kicad_sch", "A"),
        ("b.kicad_sch", "B"),
        ("c.kicad_sch", "C"),
    ] {
        handle_add_hierarchical_sheet(
                &json!({ "schematic": root.display().to_string(), "sheet_file": file, "sheet_name": name }),
                &ctx,
            )
            .await
            .unwrap();
    }
    // A=2, B=3, C=4. Delete B, leaving a gap at page 3.
    handle_delete_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "B" }),
        &ctx,
    )
    .await
    .unwrap();

    let result =
        handle_renumber_sheet_pages(&json!({ "schematic": root.display().to_string() }), &ctx)
            .await
            .unwrap();
    assert!(!result.is_error);

    let parent = cse::Schematic::load(&root).unwrap();
    assert_eq!(parent.sheets.by_name("A").unwrap().page("root"), Some("2"));
    assert_eq!(parent.sheets.by_name("C").unwrap().page("root"), Some("3"));
}

/// The eeschema-saved nested fixture in a directory of its own: the root
/// places `bank.kicad_sch` as `north` and `south`, and that file places
/// `cell.kicad_sch` as `east` and `west`; see its README for the pages.
fn nested_hierarchy_copy() -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (name, content) in [
        (
            "nested_pages.kicad_pro",
            include_str!(
                "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"
            ),
        ),
        (
            "nested_pages.kicad_sch",
            include_str!(
                "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
            ),
        ),
        (
            "bank.kicad_sch",
            include_str!(
                "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"
            ),
        ),
        (
            "cell.kicad_sch",
            include_str!(
                "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"
            ),
        ),
    ] {
        std::fs::write(tmp.path().join(name), content).unwrap();
    }
    tmp
}

#[tokio::test]
async fn renumber_sheet_pages_gives_each_placement_of_a_reused_sheet_its_own_page() {
    let tmp = nested_hierarchy_copy();
    let root = tmp.path().join("nested_pages.kicad_sch");
    let bank = tmp.path().join("bank.kicad_sch");
    let cell = tmp.path().join("cell.kicad_sch");
    let symbol_records = |path: &Path| -> Vec<Vec<(String, String)>> {
        cse::Schematic::load(path)
            .unwrap()
            .symbols
            .iter()
            .map(|symbol| symbol.instance_paths())
            .collect()
    };
    let bank_symbols_before = symbol_records(&bank);
    let cell_before = std::fs::read_to_string(&cell).unwrap();
    let ctx = test_ctx();

    let result =
        handle_renumber_sheet_pages(&json!({ "schematic": root.display().to_string() }), &ctx)
            .await
            .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let body = result_json(&result);
    assert_eq!(body["renumbered_count"], 6, "{body}");

    // Depth-first in file order: north is first in the root's file and
    // east first in bank's, so eeschema's 10, 12, 11, 2, 3, 4 become 2..7,
    // each placement of bank numbering its two sheets again.
    let root_path = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c";
    let north = format!("{root_path}/8cca053b-d9dc-44e3-a2d7-e24a663aa548");
    let south = format!("{root_path}/ed5b7508-65bd-450d-b053-99de75ca07ff");
    let east = "380650f1-fcab-4acf-8bbe-d7c7771fd834";
    let west = "69a89bb1-464e-4f4e-948b-24cc8540975b";
    let pages: Vec<(String, String, String, String)> = body["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| {
            let field = |name: &str| page[name].as_str().unwrap().to_owned();
            (
                field("sheet_name"),
                field("file"),
                field("path"),
                field("page"),
            )
        })
        .collect();
    let entry = |name: &str, file: &str, path: String, page: &str| {
        (name.to_owned(), file.to_owned(), path, page.to_owned())
    };
    assert_eq!(
        pages,
        [
            entry("north", "bank.kicad_sch", north.clone(), "2"),
            entry("east", "cell.kicad_sch", format!("{north}/{east}"), "3"),
            entry("west", "cell.kicad_sch", format!("{north}/{west}"), "4"),
            entry("south", "bank.kicad_sch", south.clone(), "5"),
            entry("east", "cell.kicad_sch", format!("{south}/{east}"), "6"),
            entry("west", "cell.kicad_sch", format!("{south}/{west}"), "7"),
        ]
    );

    let saved_root = cse::Schematic::load(&root).unwrap();
    let page_at = |sheets: &cse::Schematic, name: &str, path: &str| {
        sheets
            .sheets
            .by_name(name)
            .unwrap()
            .page_at("nested_pages", path)
            .map(str::to_owned)
    };
    assert_eq!(
        page_at(&saved_root, "north", root_path).as_deref(),
        Some("2")
    );
    assert_eq!(
        page_at(&saved_root, "south", root_path).as_deref(),
        Some("5")
    );
    let saved_bank = cse::Schematic::load(&bank).unwrap();
    assert_eq!(page_at(&saved_bank, "east", &north).as_deref(), Some("3"));
    assert_eq!(page_at(&saved_bank, "east", &south).as_deref(), Some("6"));
    assert_eq!(page_at(&saved_bank, "west", &north).as_deref(), Some("4"));
    assert_eq!(page_at(&saved_bank, "west", &south).as_deref(), Some("7"));
    for name in ["east", "west"] {
        assert_eq!(
            saved_bank.sheets.by_name(name).unwrap().instances.len(),
            2,
            "one record per placement of bank, nothing else"
        );
    }
    // Only the pages moved: the symbols' records are as eeschema wrote
    // them, and cell.kicad_sch, which places no sheet, is untouched.
    assert_eq!(symbol_records(&bank), bank_symbols_before);
    assert_eq!(std::fs::read_to_string(&cell).unwrap(), cell_before);

    // Numbered already, so a second call reports the pages and writes nothing.
    let root_after = std::fs::read_to_string(&root).unwrap();
    let bank_after = std::fs::read_to_string(&bank).unwrap();
    let again =
        handle_renumber_sheet_pages(&json!({ "schematic": root.display().to_string() }), &ctx)
            .await
            .unwrap();
    assert!(!again.is_error, "{:?}", again.content);
    assert_eq!(result_json(&again)["renumbered_count"], 6);
    assert_eq!(std::fs::read_to_string(&root).unwrap(), root_after);
    assert_eq!(std::fs::read_to_string(&bank).unwrap(), bank_after);
}

#[tokio::test]
async fn renumber_sheet_pages_judges_each_record_by_its_path() {
    let tmp = nested_hierarchy_copy();
    let root = tmp.path().join("nested_pages.kicad_sch");
    let bank = tmp.path().join("bank.kicad_sch");
    // east's two records swapped in eeschema's text, so south's page 3 is
    // listed before north's 12. The walk gives north's instance page 3: a
    // reader of the first record would take it as numbered already and
    // leave north at 12.
    let north_record = "\t\t\t\t(path \"/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548\"\n\t\t\t\t\t(page \"12\")\n\t\t\t\t)\n";
    let south_record = "\t\t\t\t(path \"/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff\"\n\t\t\t\t\t(page \"3\")\n\t\t\t\t)\n";
    let saved = std::fs::read_to_string(&bank).unwrap();
    let pair = format!("{north_record}{south_record}");
    assert_eq!(saved.matches(&pair).count(), 1, "east's two records");
    std::fs::write(
        &bank,
        saved.replacen(&pair, &format!("{south_record}{north_record}"), 1),
    )
    .unwrap();
    let north = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548";
    let south = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff";
    let east = cse::Schematic::load(&bank).unwrap();
    let east = east.sheets.by_name("east").unwrap();
    assert_eq!(east.page("nested_pages"), Some("3"), "south's record first");
    assert_eq!(east.page_at("nested_pages", north), Some("12"));

    let result = handle_renumber_sheet_pages(
        &json!({ "schematic": root.display().to_string() }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let saved = cse::Schematic::load(&bank).unwrap();
    let east = saved.sheets.by_name("east").unwrap();
    assert_eq!(east.page_at("nested_pages", north), Some("3"));
    assert_eq!(east.page_at("nested_pages", south), Some("6"));
    assert_eq!(east.instances.len(), 2);
}

#[tokio::test]
async fn linking_existing_file_with_symbols_patches_instance_paths() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let child_path = tmp.path().join("reused.kicad_sch");
    create_blank_schematic(&child_path).unwrap();

    // Put a symbol in the child file before it's ever linked.
    {
        let mut child = cse::Schematic::load(&child_path).unwrap();
        let mut sym = cse::Symbol::new("Device:R", 10.0, 10.0);
        sym.set_reference("R1");
        child.add_symbol(sym);
        child.overwrite().unwrap();
    }

    let ctx = test_ctx();
    let result = handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "reused.kicad_sch", "sheet_name": "Reused" }),
            &ctx,
        )
        .await
        .unwrap();
    assert!(!result.is_error);

    let child = cse::Schematic::load(&child_path).unwrap();
    let sym = child.symbols.by_reference("R1").unwrap();
    // eeschema path format: "/<root-uuid>/<sheet-symbol-uuid>", keyed
    // under the default project name (the parent file's stem).
    let parent = cse::Schematic::load(&root).unwrap();
    let hier_path = format!(
        "/{}/{}",
        parent.uuid.as_deref().expect("root uuid must exist"),
        parent.sheets.by_name("Reused").unwrap().uuid
    );
    assert!(sym.has_instance_path("root", &hier_path));
}

// ─── PR-B: sheet pin lifecycle ─────────────────────────────────────────

fn add_label(sch_path: &Path, text: &str, shape: &str, x: f64, y: f64) {
    let mut sch = cse::Schematic::load(sch_path).unwrap();
    sch.add_hierarchical_label(text, shape, x, y);
    sch.overwrite().unwrap();
}

#[tokio::test]
async fn import_sheet_pins_creates_matching_pins_from_labels() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
    let child_path = tmp.path().join("power.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    add_label(&child_path, "GND", "passive", 5.0, 10.0);

    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("Power").unwrap();
    assert_eq!(sheet.pins.len(), 2);
    assert_eq!(sheet.pin_by_name("VIN").unwrap().pin_type, "input");
    assert_eq!(sheet.pin_by_name("GND").unwrap().pin_type, "passive");
}

#[tokio::test]
async fn import_sheet_pins_skips_already_imported_names() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
    let child_path = tmp.path().join("power.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);

    handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
        &ctx,
    )
    .await
    .unwrap();
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let parent = cse::Schematic::load(&root).unwrap();
    assert_eq!(parent.sheets.by_name("Power").unwrap().pins.len(), 1); // not duplicated
}

#[tokio::test]
async fn add_sheet_pin_writes_a_rotation_kicad_can_load() {
    // Regression for #303: the pin used to be written as `(at x y)` with no
    // rotation, and KiCAD then refused to load the whole schematic.
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "TESTNET", "pin_type": "input", "x": 100.0, "y": 105.0 }),
            &ctx,
        )
        .await
        .unwrap();
    assert!(!result.is_error);

    let written = std::fs::read_to_string(&root).unwrap();
    assert!(
        written.contains("(at 100 105 0)"),
        "sheet pin must be written with a rotation, got: {}",
        written
            .lines()
            .skip_while(|l| !l.contains("(pin \"TESTNET\""))
            .take(3)
            .collect::<Vec<_>>()
            .join("\n")
    );

    // And it must survive a reload through the same parser.
    let parent = cse::Schematic::load(&root).unwrap();
    let pin_rotation = parent.sheets.by_name("A").unwrap().pins[0].at.rotation;
    assert_eq!(pin_rotation, Some(0.0));
}

#[tokio::test]
async fn add_sheet_pin_rejects_duplicate_name() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

    let args = json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 });
    let result = handle_add_sheet_pin(&args, &ctx).await.unwrap();
    assert!(!result.is_error);

    let result2 = handle_add_sheet_pin(&args, &ctx).await.unwrap();
    assert!(result2.is_error);
}

// ─── sheet pin sides ───────────────────────────────────────────────────
//
// The default sheet `handle_add_hierarchical_sheet` writes is 80 × 50 at
// (50, 50), so its edges are x = 50 (left), x = 130 (right), y = 50 (top)
// and y = 100 (bottom).

/// A sheet with the default box, plus the paths to work on it.
async fn sheet_for_pins(
    tmp: &TempDir,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> PathBuf {
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            ctx,
        )
        .await
        .unwrap();
    root
}

fn pin_rotation(root: &Path, pin_name: &str) -> Option<f64> {
    cse::Schematic::load(root)
        .unwrap()
        .sheets
        .by_name("A")
        .unwrap()
        .pin_by_name(pin_name)
        .unwrap()
        .at
        .rotation
}

#[tokio::test]
async fn add_sheet_pin_writes_the_rotation_each_side_selects() {
    // KiCad reads a sheet pin's edge from its rotation, so `side` has to
    // reach the file as an angle. 90 and 270 were unreachable from any tool.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    // name, side, position on that edge, the angle KiCad reads it back as
    let cases = [
        ("R_PIN", "right", 130.0, 55.0, 0.0),
        ("T_PIN", "top", 60.0, 50.0, 90.0),
        ("L_PIN", "left", 50.0, 60.0, 180.0),
        ("B_PIN", "bottom", 70.0, 100.0, 270.0),
    ];
    for (name, side, x, y, expected_rotation) in cases {
        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": x, "y": y, "side": side }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{side} pin refused: {:?}", result.content);
        assert_eq!(
            result_json(&result)["side"],
            json!(side),
            "the reported side must be read back off the written pin"
        );
        assert_eq!(
            pin_rotation(&root, name),
            Some(expected_rotation),
            "'{side}' must reach the file as {expected_rotation}"
        );
    }
}

#[tokio::test]
async fn add_sheet_pin_refuses_a_position_off_the_named_edge() {
    // The whole point of the parameter: KiCad would accept this write and
    // then move the pin to the top edge, so the file would stop describing
    // what the editor shows.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    let result = handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "STRAY", "pin_type": "input",
                     "x": 60.0, "y": 75.0, "side": "top" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error, "a position off the named edge must refuse");
    let message = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    assert!(
        message.contains("'top' edge") && message.contains("y = 50"),
        "the refusal must name the edge and where it is, got: {message}"
    );
    let sheet_pins = cse::Schematic::load(&root)
        .unwrap()
        .sheets
        .by_name("A")
        .unwrap()
        .pins
        .len();
    assert_eq!(sheet_pins, 0, "a refused call must write nothing");
}

#[tokio::test]
async fn add_sheet_pin_without_a_side_still_accepts_any_position() {
    // Scope test, not coverage: it survives neutering every new guard. It
    // is here because the change has to be purely additive — the position
    // check rides on `side`, so a caller that never passed one keeps the
    // behaviour it had, off-edge position and all.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    let result = handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "LEGACY", "pin_type": "input", "x": 100.0, "y": 105.0 }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!result.is_error, "an old-style call must keep working");
    assert_eq!(pin_rotation(&root, "LEGACY"), Some(0.0));
}

#[tokio::test]
async fn add_sheet_pin_refuses_a_position_past_the_end_of_the_named_edge() {
    // Measured against KiCad 10.0.6: a pin on the right edge's x but below
    // the box was rewritten from `(at 130 140 0)` to `(at 130 100 0)` — the
    // edge constrains the pin along its length as well as across it.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    let result = handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "PAST_END", "pin_type": "input",
                     "x": 130.0, "y": 140.0, "side": "right" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error, "a position past the corner must refuse");
    let message = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    assert!(
        message.contains("past the end of the 'right' edge") && message.contains("to 100"),
        "the refusal must say the edge ran out and where, got: {message}"
    );
}

#[tokio::test]
async fn add_sheet_pin_accepts_a_pin_on_a_corner() {
    // Both corners of an edge are on it: KiCad left `(at 130 50 0)` and
    // `(at 130 100 0)` untouched, so the span check has to be inclusive.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    for (name, y) in [("TOP_CORNER", 50.0), ("BOTTOM_CORNER", 100.0)] {
        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 130.0, "y": y, "side": "right" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{name} refused: {:?}", result.content);
    }
}

#[tokio::test]
async fn add_sheet_pin_refuses_a_side_that_is_not_an_edge() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    let result = handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "VCC", "pin_type": "input",
                     "x": 130.0, "y": 55.0, "side": "north" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error, "'north' is not a sheet edge");
}

/// The pin the file holds, read back the long way round rather than through
/// the handler that is under test.
fn saved_pin(root: &Path, pin_name: &str) -> cse::SheetPin {
    cse::Schematic::load(root)
        .unwrap()
        .sheets
        .by_name("A")
        .unwrap()
        .pin_by_name(pin_name)
        .unwrap()
        .clone()
}

#[tokio::test]
async fn add_sheet_pin_takes_the_rotation_from_the_side_not_the_position() {
    // Negative control for the rotation write. Every other side case sits on
    // exactly one edge, so an implementation that inferred the side from the
    // position — never mind the argument — would pass all of them. A corner
    // belongs to two edges at once, so the same point has to produce a
    // different rotation depending on which edge the caller named, and only
    // an implementation that reads the argument can do that.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    // (130, 50) is the top-right corner of the default box: the right
    // edge's x and the top edge's y, both exactly.
    for (name, side, expected_rotation) in [("CORNER_R", "right", 0.0), ("CORNER_T", "top", 90.0)] {
        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 130.0, "y": 50.0, "side": side }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{name} refused: {:?}", result.content);
        assert_eq!(
            pin_rotation(&root, name),
            Some(expected_rotation),
            "'{side}' at the shared corner must reach the file as {expected_rotation}"
        );
        assert_eq!(
            result_json(&result)["side"],
            json!(side),
            "the reported side must follow the written rotation"
        );
    }
}

#[tokio::test]
async fn add_sheet_pin_reports_the_saved_position_not_the_requested_one() {
    // The schematic writer holds six decimal places, so a finer position
    // cannot reach the file intact. That is the one place where the saved
    // pin and the request differ observably, and it is what tells a response
    // derived from the file apart from one that restates its arguments.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    // Inside SHEET_PIN_EDGE_TOLERANCE_MM, so the edge guard accepts it —
    // the subject here is the response, not a refusal.
    let requested_x = 130.000_000_4_f64;
    let requested_y = 55.000_000_4_f64;
    let result = handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "FINE", "pin_type": "input",
                     "x": requested_x, "y": requested_y, "side": "right" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let saved = saved_pin(&root, "FINE");
    assert_ne!(
        saved.at.x, requested_x,
        "the fixture proves nothing unless the file really does round the request"
    );
    assert_ne!(saved.at.y, requested_y);

    let body = result_json(&result);
    assert_eq!(
        body["x"],
        json!(saved.at.x),
        "x must be read back off the saved pin, got {body}"
    );
    assert_eq!(
        body["y"],
        json!(saved.at.y),
        "y must be read back off the saved pin, got {body}"
    );
    assert_ne!(body["x"], json!(requested_x), "x must not echo the request");
    assert_ne!(body["y"], json!(requested_y), "y must not echo the request");
}

#[tokio::test]
async fn edit_sheet_pin_reports_the_saved_position_not_the_requested_one() {
    // Same control, one tool over: `edit_sheet_pin` built its summary from
    // the in-memory pin before the commit, which is the request by another
    // name.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input",
                     "x": 130.0, "y": 55.0, "side": "right" }),
        &ctx,
    )
    .await
    .unwrap();

    let requested_x = 130.000_000_4_f64;
    let requested_y = 60.000_000_4_f64;
    let result = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": requested_x, "y": requested_y,
                     "side": "right" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let saved = saved_pin(&root, "CLK");
    assert_ne!(
        saved.at.x, requested_x,
        "the fixture proves nothing unless the file really does round the request"
    );
    assert_ne!(saved.at.y, requested_y);

    let pin = &result_json(&result)["pin"];
    assert_eq!(pin["x"], json!(saved.at.x), "x must come off the saved pin");
    assert_eq!(pin["y"], json!(saved.at.y), "y must come off the saved pin");
    assert_ne!(pin["x"], json!(requested_x), "x must not echo the request");
    assert_ne!(pin["y"], json!(requested_y), "y must not echo the request");
    assert_eq!(pin["side"], json!("right"));
}

#[tokio::test]
async fn edit_sheet_pin_reports_the_name_it_saved_under() {
    // A rename moves the pin the response describes, so the read-back has to
    // follow it. Reporting the old name would either fail to find the pin or
    // find a different one.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "OLD", "pin_type": "input",
                     "x": 130.0, "y": 55.0, "side": "right" }),
        &ctx,
    )
    .await
    .unwrap();

    let result = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "OLD", "new_name": "NEW", "pin_type": "output" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let pin = &result_json(&result)["pin"];
    assert_eq!(pin["name"], json!("NEW"));
    assert_eq!(pin["pin_type"], json!("output"));
    assert_eq!(saved_pin(&root, "NEW").pin_type, "output");
}

#[tokio::test]
async fn edit_sheet_pin_moves_a_pin_to_another_edge() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 130.0, "y": 55.0 }),
        &ctx,
    )
    .await
    .unwrap();

    let result = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": 65.0, "y": 100.0, "side": "bottom" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = result_json(&result);
    assert_eq!(body["changed_fields"], json!(["position", "side"]));
    assert_eq!(body["pin"]["side"], json!("bottom"));
    assert_eq!(pin_rotation(&root, "CLK"), Some(270.0));
}

#[tokio::test]
async fn edit_sheet_pin_judges_the_side_against_the_position_it_is_given() {
    // `side` and `x`+`y` in one call describe the pin's end state, so the
    // check has to run after the move, not against the position replaced.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 130.0, "y": 55.0 }),
        &ctx,
    )
    .await
    .unwrap();

    // The pin is on the right edge; the new position is on the top edge.
    // Judged against the old position this would refuse, and it must not.
    let ok = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": 65.0, "y": 50.0, "side": "top" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!ok.is_error, "{:?}", ok.content);
    assert_eq!(pin_rotation(&root, "CLK"), Some(90.0));

    // And the reverse: a move that lands off the named edge is refused.
    let refused = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": 65.0, "y": 60.0, "side": "top" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(refused.is_error, "a move off the named edge must refuse");
    assert_eq!(
        pin_rotation(&root, "CLK"),
        Some(90.0),
        "a refused edit leaves the pin as it was"
    );
}

#[tokio::test]
async fn edit_sheet_pin_refuses_a_side_the_pin_is_not_already_on() {
    // `side` with no position: the pin does not move, so it has to already
    // be on that edge.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 130.0, "y": 55.0 }),
        &ctx,
    )
    .await
    .unwrap();

    let result = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "side": "bottom" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert_eq!(pin_rotation(&root, "CLK"), Some(0.0), "nothing was written");
}

#[tokio::test]
async fn edit_sheet_pin_counts_side_on_its_own_as_a_change() {
    // `side` on its own is a legal one-field edit, not the "no fields to
    // change" refusal — and here it is a real one, moving the pin from the
    // right edge it defaulted to onto the left.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 50.0, "y": 60.0 }),
        &ctx,
    )
    .await
    .unwrap();

    let result = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = result_json(&result);
    assert_eq!(body["changed_fields"], json!(["side"]));
    assert_eq!(body["requested_fields"], json!(["side"]));
    assert_eq!(body["changed"], json!(true));
    assert_eq!(pin_rotation(&root, "CLK"), Some(180.0));
}

#[tokio::test]
async fn edit_sheet_pin_does_not_count_a_restated_side_as_a_change() {
    // `changed_fields` describes the delta that was saved, not the
    // arguments that were sent. A caller that sets `side` unconditionally
    // restates the edge the pin is already on, and reporting that as a
    // change would make the response say the file moved when it did not.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input",
                     "x": 60.0, "y": 100.0, "side": "bottom" }),
        &ctx,
    )
    .await
    .unwrap();
    let before = std::fs::read(&root).unwrap();

    let result = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "side": "bottom" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = result_json(&result);
    assert_eq!(
        body["changed_fields"],
        json!([]),
        "nothing differed, so nothing may be reported as changed"
    );
    assert_eq!(body["changed"], json!(false));
    assert_eq!(
        body["requested_fields"],
        json!(["side"]),
        "the request is still reported — it was made, it just changed nothing"
    );
    assert_eq!(body["pin"]["side"], json!("bottom"));
    assert!(
        std::fs::read(&root).unwrap() == before,
        "a no-op edit must not rewrite the file"
    );
}

#[tokio::test]
async fn import_sheet_pins_stacks_along_a_top_or_bottom_edge() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    add_label(&child_path, "GND", "passive", 5.0, 10.0);

    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "top" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    assert_eq!(result_json(&result)["side"], json!("top"));

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    for name in ["VIN", "GND"] {
        let pin = sheet.pin_by_name(name).unwrap();
        assert_eq!(pin.at.rotation, Some(90.0), "{name} must face the top edge");
        assert_eq!(pin.at.y, 50.0, "{name} must sit on the top edge itself");
    }
    // Stacked along the edge rather than piled on one point.
    assert_ne!(
        sheet.pin_by_name("VIN").unwrap().at.x,
        sheet.pin_by_name("GND").unwrap().at.x
    );
    assert!(
        sheet.pins.iter().all(|p| p.at.x >= 50.0),
        "a top-edge stack runs across the box from its left corner"
    );
}

#[tokio::test]
async fn import_sheet_pins_keeps_placing_a_left_or_right_stack_down_the_edge() {
    // Scope test: it survives neutering the new guards, and exists because
    // the two old sides must land exactly where they always did.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    add_label(&child_path, "GND", "passive", 5.0, 10.0);

    handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    assert_eq!(sheet.pin_by_name("VIN").unwrap().at.x, 50.0);
    assert_eq!(sheet.pin_by_name("VIN").unwrap().at.y, 52.54);
    assert_eq!(sheet.pin_by_name("GND").unwrap().at.y, 55.08);
    assert_eq!(sheet.pin_by_name("GND").unwrap().at.rotation, Some(180.0));
}

#[tokio::test]
async fn import_sheet_pins_reports_no_side_when_it_saved_no_pin() {
    // The reported side is read off a pin the import actually wrote. An
    // import that wrote nothing has none to read, and has to say so rather
    // than assert the side it was asked for — the only case in which a
    // derived answer and an echoed one differ.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);

    handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "top" }),
        &ctx,
    )
    .await
    .unwrap();

    // Second pass: the only label already has a pin, so nothing is saved —
    // and a different side is asked for, so an echo would be visibly wrong.
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "bottom" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);
    let body = result_json(&result);
    assert_eq!(body["imported_pins"], json!([]));
    assert_eq!(body["skipped_existing"], json!(["VIN"]));
    assert_eq!(
        body["side"],
        serde_json::Value::Null,
        "an import that saved no pin has no side to report"
    );
}

/// Give a pin a rotation that names no edge — the shape a file written by
/// something other than these tools can carry.
fn set_pin_rotation(root: &Path, pin_name: &str, rotation: Option<f64>) {
    let mut sch = cse::Schematic::load(root).unwrap();
    sch.sheets
        .by_name_mut("A")
        .unwrap()
        .pin_by_name_mut(pin_name)
        .unwrap()
        .at
        .rotation = rotation;
    sch.overwrite().unwrap();
}

#[tokio::test]
async fn import_sheet_pins_counts_a_pin_whose_rotation_names_no_edge() {
    // Counting only the pins on the selected edge is more precise than
    // counting every pin on the sheet, and precision cost a safety margin
    // the blunt count had by accident: a pin whose rotation names no edge
    // belongs to no edge under that filter, so the stack walks over it.
    // If we cannot tell which edge a pin is on, we have to assume it could
    // be this one — stacking further out is safe, stacking over it is not.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "ODD", "pin_type": "passive",
                     "x": 50.0, "y": 52.54, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    // Exactly where the first imported left-edge pin would otherwise land.
    set_pin_rotation(&root, "ODD", None);

    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    let vin = sheet.pin_by_name("VIN").unwrap();
    let odd = sheet.pin_by_name("ODD").unwrap();
    assert_ne!(
        (vin.at.x, vin.at.y),
        (odd.at.x, odd.at.y),
        "an import must not stack over a pin whose edge it cannot determine"
    );
    assert_eq!(
        vin.at.y, 55.08,
        "the unattributable pin has to occupy a slot, so the import starts at the next one"
    );
}

#[tokio::test]
async fn import_sheet_pins_refuses_a_left_edge_import_that_runs_past_the_corner() {
    // The sheet box is 80 x 50 mm, so its left edge holds 19 pins at
    // 2.54 mm. The nineteenth is the last that fits; the twentieth lands at
    // y = 100.8, past the corner at y = 100, and KiCad would pull it back
    // onto the corner. The import has to refuse before writing any of it.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    let child_path = tmp.path().join("a.kicad_sch");
    for n in 0..19 {
        add_label(
            &child_path,
            &format!("NET{n}"),
            "passive",
            5.0,
            5.0 + n as f64,
        );
    }

    // A full edge is not an overflowing one: all nineteen must land.
    let filled = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!filled.is_error, "{:?}", filled.content);
    let parent = cse::Schematic::load(&root).unwrap();
    assert_eq!(parent.sheets.by_name("A").unwrap().pins.len(), 19);
    assert_eq!(
        parent
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name("NET18")
            .unwrap()
            .at
            .y,
        98.26,
        "the last pin that fits sits 2.54 mm short of the corner"
    );

    // One more label, and the edge is out of room.
    add_label(&child_path, "ONE_TOO_MANY", "passive", 5.0, 30.0);
    let before = std::fs::read(&root).unwrap();

    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error, "an import past the corner must refuse");
    let message = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    assert!(
        message.contains("'left' edge")
            && message.contains("19 sheet pins")
            && message.contains("ONE_TOO_MANY"),
        "the refusal must name the edge, its capacity and the pin that did not fit, got: \
             {message}"
    );
    assert!(
        std::fs::read(&root).unwrap() == before,
        "a refused import must leave the file byte-identical"
    );
    let after = cse::Schematic::load(&root).unwrap();
    let sheet = after.sheets.by_name("A").unwrap();
    assert_eq!(sheet.pins.len(), 19, "no pin was written");
    assert!(
        sheet.pin_by_name("ONE_TOO_MANY").is_none(),
        "the overflowing pin must not be on the sheet"
    );
}

#[tokio::test]
async fn import_sheet_pins_refuses_a_top_edge_import_that_runs_past_the_corner() {
    // Same failure one axis over: the 80 mm top edge holds 31 pins, so the
    // thirty-second lands at x = 131.28 against a corner at x = 130. This
    // one overflows from an empty sheet, so a loop that wrote as it went
    // would leave thirty-one pins behind — the assertion below is that the
    // file is untouched, not merely that an error came back.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    let child_path = tmp.path().join("a.kicad_sch");
    for n in 0..32 {
        add_label(
            &child_path,
            &format!("BUS{n}"),
            "passive",
            5.0,
            5.0 + n as f64,
        );
    }
    let before = std::fs::read(&root).unwrap();

    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "top" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error, "an import past the corner must refuse");
    let message = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    assert!(
        message.contains("'top' edge")
            && message.contains("31 sheet pins")
            && message.contains("is empty"),
        "the refusal must name the edge and its capacity, got: {message}"
    );
    assert!(
        std::fs::read(&root).unwrap() == before,
        "a refused import must leave the file byte-identical"
    );
    assert_eq!(
        cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("A")
            .unwrap()
            .pins
            .len(),
        0,
        "not one of the thirty-two pins was written"
    );
}

#[tokio::test]
async fn import_sheet_pins_stacks_below_the_pins_already_on_that_edge() {
    // The stack used to start below *every* pin on the sheet, so pins on
    // one edge pushed the next import down another edge and eventually off
    // the end of it. Only the pins carrying this edge's rotation count.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    for (name, y) in [("R0", 60.0), ("R1", 70.0), ("R2", 80.0)] {
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 130.0, "y": y, "side": "right" }),
            &ctx,
        )
        .await
        .unwrap();
    }
    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);

    handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    let parent = cse::Schematic::load(&root).unwrap();
    let vin = parent
        .sheets
        .by_name("A")
        .unwrap()
        .pin_by_name("VIN")
        .unwrap()
        .clone();
    assert_eq!(vin.at.x, 50.0);
    assert_eq!(
        vin.at.y, 52.54,
        "the left edge is empty, so the first imported pin takes its first slot"
    );
}

#[tokio::test]
async fn import_sheet_pins_starts_after_the_furthest_pin_on_a_sparse_edge() {
    // The next slot came from the *count* of pins on the edge, not from how
    // far down the edge they actually reach. Two pins in slots 1 and 3 count
    // as two, so the import took slot 3 and landed on top of the second one.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    for (name, y) in [("A1", 52.54), ("A3", 57.62)] {
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 50.0, "y": y, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
    }
    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);

    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    let vin = sheet.pin_by_name("VIN").unwrap();
    let a3 = sheet.pin_by_name("A3").unwrap();
    assert_ne!(
        (vin.at.x, vin.at.y),
        (a3.at.x, a3.at.y),
        "an import must not stack over a pin already on the selected edge"
    );
    assert_eq!(
        vin.at.y, 60.16,
        "the stack continues after the furthest pin on the edge, not after the count of them"
    );
}

#[tokio::test]
async fn import_sheet_pins_reads_a_slot_the_division_cannot_represent_exactly() {
    // Deriving a slot from a coordinate is a division, and the spacing does
    // not divide cleanly in binary: (62.7 - 50.0) / 2.54 is 5.000000000000001,
    // so rounding outward without a tolerance reads slot 5 as slot 6 and the
    // import skips a slot. It goes wrong at slots 5, 10, 12, 13, 17, 24, 26
    // and 31 within one sheet; the other tests here sit on 1, 3 and 19, where
    // the error happens to fall the harmless way, so none of them can see it.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "FIFTH", "pin_type": "input",
                     "x": 50.0, "y": 62.7, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let parent = cse::Schematic::load(&root).unwrap();
    let vin = parent
        .sheets
        .by_name("A")
        .unwrap()
        .pin_by_name("VIN")
        .unwrap()
        .clone();
    assert_eq!(
        vin.at.y, 65.24,
        "a pin on slot 5 must be read as slot 5, so the import takes slot 6"
    );
}

#[tokio::test]
async fn import_sheet_pins_ignores_a_pin_the_sheet_shrank_away_from() {
    // `edit_sheet` resizes a sheet without moving its pins, so shrinking one
    // strands them past the new corner. Such a pin names the edge but is not
    // on it, and measuring it would report the edge filled through a slot it
    // no longer has — refusing an import onto an edge that holds no valid pin
    // at all. Its coordinate still blocks a slot, and so does the corner
    // KiCad would clamp it to; here both are off the shortened edge, so the
    // import correctly starts at the first slot.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "DEEP", "pin_type": "input",
                     "x": 50.0, "y": 98.26, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    // The 50 mm left edge becomes a 20 mm one; DEEP is now off the box.
    handle_edit_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 20.0 }),
        &ctx,
    )
    .await
    .unwrap();

    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(
        !result.is_error,
        "a pin the sheet shrank away from must not refuse the import: {:?}",
        result.content
    );

    let parent = cse::Schematic::load(&root).unwrap();
    let vin = parent
        .sheets
        .by_name("A")
        .unwrap()
        .pin_by_name("VIN")
        .unwrap()
        .clone();
    assert_eq!(
        vin.at.y, 52.54,
        "the stranded pin cannot say where the stack ends, and the slots it and its clamp \
             point occupy are both off the shortened edge, so the first slot is genuinely free"
    );
}

#[tokio::test]
async fn import_sheet_pins_names_the_free_slots_when_one_outlying_pin_fills_the_edge() {
    // Continuing after the furthest pin is what #514's review asked for, and
    // it has a consequence worth stating: one pin parked on the last slot
    // fills the edge "through" that slot while every slot before it is free,
    // so the import refuses where it used to place pins into the gap. The
    // behaviour is intended; sending that caller to `edit_sheet` would not be.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "LAST", "pin_type": "input",
                     "x": 50.0, "y": 98.26, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error, "the edge is filled through its last slot");
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], "import_sheet_pins", "{body}");
    assert_eq!(
        body["error"]["reasons"],
        json!(["the 'left' edge of sheet 'A' has no slot for 'VIN'"]),
        "{body}"
    );

    let message = format!("{:?}", result.content);
    assert!(
        message.contains("18 slot(s) before it are empty"),
        "the refusal must say the slots below the outlying pin are free: {message}"
    );
    assert!(
        message.contains("moving or deleting the outlying pin"),
        "and must name the remedy that actually applies: {message}"
    );

    let parent = cse::Schematic::load(&root).unwrap();
    assert_eq!(
        parent.sheets.by_name("A").unwrap().pins.len(),
        1,
        "no pin was written"
    );
}

#[tokio::test]
async fn import_sheet_pins_does_not_walk_onto_a_pin_whose_rotation_names_no_edge() {
    // The reserve used to be a COUNT. It stepped the stack past one slot per
    // unattributable pin, wherever that pin actually sat, so a single-label
    // import cleared it and a multi-label import walked straight over it.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "ODD", "pin_type": "passive",
                     "x": 50.0, "y": 62.7, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    set_pin_rotation(&root, "ODD", None);

    let child_path = tmp.path().join("a.kicad_sch");
    for n in ["N1", "N2", "N3", "N4", "N5"] {
        add_label(&child_path, n, "input", 5.0, 5.0);
    }
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{:?}", result.content);

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    assert_eq!(sheet.pins.len(), 6, "all five labels were imported");
    let odd = sheet.pin_by_name("ODD").unwrap().clone();
    let on_top: Vec<_> = sheet
        .pins
        .iter()
        .filter(|p| p.name != "ODD" && (p.at.x, p.at.y) == (odd.at.x, odd.at.y))
        .map(|p| p.name.clone())
        .collect();
    assert!(
        on_top.is_empty(),
        "an import must step over the pin at ({}, {}), not onto it: {:?}",
        odd.at.x,
        odd.at.y,
        on_top
    );
}

#[tokio::test]
async fn sheet_pin_edge_capacity_counts_an_exact_multiple_span() {
    // (50.0 + 5.08) - 50.0 is 5.079999999999998, so an untoleranced floor()
    // reads a two-slot edge as one. The undercount decides which pins count
    // as being on the edge, so it stranded a valid pin and let an import
    // write over it.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_edit_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 5.08 }),
        &ctx,
    )
    .await
    .unwrap();
    let parent = cse::Schematic::load(&root).unwrap();
    let sheet_box = SheetBox::of(parent.sheets.by_name("A").unwrap());
    assert_eq!(
        sheet_pin_edge_capacity(sheet_box, "left"),
        2,
        "a 5.08 mm edge is exactly two slots"
    );
}

#[tokio::test]
async fn import_sheet_pins_does_not_overwrite_a_pin_on_an_exact_multiple_edge() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_edit_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 5.08 }),
        &ctx,
    )
    .await
    .unwrap();
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "LAST", "pin_type": "input",
                     "x": 50.0, "y": 55.08, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    let before = std::fs::read(&root).unwrap();
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    let last = sheet.pin_by_name("LAST").unwrap().clone();
    if let Some(vin) = sheet.pin_by_name("VIN") {
        assert_ne!(
            (vin.at.x, vin.at.y),
            (last.at.x, last.at.y),
            "the last slot is occupied, so the import must not take it"
        );
    } else {
        assert!(result.is_error, "an import that wrote nothing must say why");
        assert_eq!(
            std::fs::read(&root).unwrap(),
            before,
            "a refused import must leave the file byte-identical"
        );
    }
}

#[tokio::test]
async fn import_sheet_pins_blocks_the_slot_a_stranded_pin_will_be_clamped_onto() {
    // A pin past the end of an edge does not stay there — KiCad pulls it back
    // to the corner. On an edge whose length is an exact number of slots that
    // corner IS a slot, so the stranded pin's own coordinate is not the only
    // one an import has to avoid. Here the edge becomes 5.08 mm (two slots)
    // with a pin at y = 60 left outside it, which clamps onto slot 2.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "STRANDED", "pin_type": "input",
                     "x": 50.0, "y": 60.0, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    handle_edit_sheet(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 5.08 }),
        &ctx,
    )
    .await
    .unwrap();

    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "ONE", "input", 5.0, 5.0);
    add_label(&child_path, "TWO", "input", 5.0, 5.0);
    let before = std::fs::read(&root).unwrap();
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();

    // Only slot 1 is free: slot 2 is where the stranded pin will be clamped.
    // Two labels therefore cannot both fit, and the import refuses entire.
    assert!(
        result.is_error,
        "slot 2 belongs to the pin KiCad will clamp back onto the corner"
    );
    assert_eq!(
        std::fs::read(&root).unwrap(),
        before,
        "a refused import must leave the file byte-identical"
    );
}

#[tokio::test]
async fn import_sheet_pins_survives_a_sheet_with_a_negative_size() {
    // A backwards span is no longer reachable through `edit_sheet` — it
    // refuses a non-positive size — but a file written by an older Copperpour,
    // by hand, or by another tool can still carry one, so the guard still
    // has a job. Turning a coordinate into a slot must not assert on the
    // bound order: a panic here takes the server down, where an error or a
    // placement does not.
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;
    let added = handle_add_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "P", "pin_type": "input",
                     "x": 50.0, "y": 60.0, "side": "left" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!added.is_error, "the pin must exist before the resize");
    // Invert the span in the file itself, and prove the inversion landed.
    // The previous version of this test asked `edit_sheet` to do it and
    // discarded the result; once that call began refusing, the sheet stayed
    // rectangular and this test passed while exercising nothing.
    let written = std::fs::read_to_string(&root).unwrap();
    let inverted = written.replace("(size 80 50)", "(size 80 -20)");
    assert_ne!(
        inverted, written,
        "fixture: the sheet's size literal was not found, so the span was never inverted"
    );
    std::fs::write(&root, &inverted).unwrap();
    assert_eq!(
        cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("A")
            .unwrap()
            .height,
        -20.0,
        "fixture: the sheet must read back with a backwards span"
    );

    let child_path = tmp.path().join("a.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
        &ctx,
    )
    .await;
    assert!(
        result.is_ok(),
        "a backwards span must not panic — it is a malformed box, not a crash"
    );
}

#[tokio::test]
async fn import_sheet_pins_refuses_a_side_that_is_not_an_edge() {
    let tmp = TempDir::new().unwrap();
    let ctx = test_ctx();
    let root = sheet_for_pins(&tmp, &ctx).await;

    let result = handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "middle" }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error);
}

#[tokio::test]
async fn add_sheet_pin_rejects_invalid_pin_type() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "not_a_type", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn edit_sheet_pin_renames_and_retypes() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
    handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "new_name": "VDD", "pin_type": "output" }),
            &ctx,
        )
        .await
        .unwrap();
    assert!(!result.is_error);

    let parent = cse::Schematic::load(&root).unwrap();
    let sheet = parent.sheets.by_name("A").unwrap();
    assert!(sheet.pin_by_name("VCC").is_none());
    let renamed = sheet.pin_by_name("VDD").unwrap();
    assert_eq!(renamed.pin_type, "output");
}

#[tokio::test]
async fn edit_sheet_pin_with_no_fields_errors() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
    handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_edit_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn delete_sheet_pin_removes_it() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
    handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_delete_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let parent = cse::Schematic::load(&root).unwrap();
    assert!(
        parent
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name("VCC")
            .is_none()
    );
}

#[tokio::test]
async fn delete_sheet_pin_not_found_errors() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

    let result = handle_delete_sheet_pin(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "Nope" }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn validate_sheet_pins_reports_mismatches() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
    let child_path = tmp.path().join("power.kicad_sch");
    // Label with no pin, and (below) a pin with no label — deliberate mismatch.
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "Power", "pin_name": "GND", "pin_type": "passive", "x": 130.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

    let result =
        handle_validate_sheet_pins(&json!({ "schematic": root.display().to_string() }), &ctx)
            .await
            .unwrap();
    assert!(!result.is_error);

    let text = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["issue_count"], 1);
    let issue = &report["issues"][0];
    assert_eq!(issue["sheet"], "Power");
    assert!(
        issue["labels_without_pins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "VIN")
    );
    assert!(
        issue["pins_without_labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "GND")
    );
}

#[tokio::test]
async fn validate_sheet_pins_reports_no_issues_when_synced() {
    let tmp = TempDir::new().unwrap();
    let root = blank_schematic(tmp.path(), "root.kicad_sch");
    let ctx = test_ctx();
    handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
    let child_path = tmp.path().join("power.kicad_sch");
    add_label(&child_path, "VIN", "input", 5.0, 5.0);
    handle_import_sheet_pins(
        &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
        &ctx,
    )
    .await
    .unwrap();

    let result =
        handle_validate_sheet_pins(&json!({ "schematic": root.display().to_string() }), &ctx)
            .await
            .unwrap();
    let text = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["issue_count"], 0);
}

fn real_hierarchy_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("probe.kicad_sch");
    std::fs::write(
        &path,
        include_str!("../../../../copperpour-core/tests/fixtures/junction_sheet_pin.kicad_sch"),
    )
    .unwrap();
    path
}

#[tokio::test(flavor = "current_thread")]
async fn hierarchy_handlers_refuse_bad_prospective_results_without_writing() {
    let tmp = TempDir::new().unwrap();
    let root = real_hierarchy_fixture(tmp.path());
    let ctx = test_ctx();
    let before = std::fs::read_to_string(&root).unwrap();
    HIERARCHY_PROSPECTIVE_FAULT.with(|fault| {
        *fault.borrow_mut() = Some(HierarchyProspectiveFault::Replace {
            from: "(at 75 80)".to_owned(),
            to: "(at 76 80)".to_owned(),
        });
    });
    let refusal = handle_move_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "sheet_name": "test",
            "x": 75.0,
            "y": 80.0,
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(
        extract_error_kind(&refusal).as_deref(),
        Some("stale_target")
    );
    assert_eq!(
        std::fs::read_to_string(&root).unwrap(),
        before,
        "move_sheet must leave the real KiCad file byte-identical"
    );

    let deleted_sheet = cse::Schematic::load(&root)
        .unwrap()
        .sheets
        .by_name("test")
        .unwrap()
        .to_sexp();
    HIERARCHY_PROSPECTIVE_FAULT.with(|fault| {
        *fault.borrow_mut() = Some(HierarchyProspectiveFault::RestoreDeletedSheet(
            cse::sexp::writer::write(&deleted_sheet),
        ));
    });
    let refusal = handle_delete_sheet(
        &json!({
            "schematic": root.display().to_string(),
            "sheet_name": "test",
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(
        extract_error_kind(&refusal).as_deref(),
        Some("stale_target")
    );
    assert_eq!(
        std::fs::read_to_string(&root).unwrap(),
        before,
        "delete_sheet must leave the real KiCad file byte-identical"
    );
}
