use super::{schematic_text_justify, tools};
use crate::mcp::protocol::CallToolResult;
use crate::tools::ToolContext;
use serde_json::json;
use std::io::Write;
use std::sync::Arc;

const SCH: &str = "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Device:R\"\n\t\t\t(property \"Reference\" \"R\")\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(at 100 80 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"R1\"\n\t\t\t(at 100 75 0)\n\t\t)\n\t)\n\t(sheet_instances\n\t\t(path \"/\" (page \"1\"))\n\t)\n)\n";

async fn add_text_inner(text: &str, justify: Option<&str>) -> (String, CallToolResult) {
    let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
    f.write_all(SCH.as_bytes()).unwrap();
    f.flush().unwrap();

    let def = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "add_schematic_text")
        .unwrap();
    let cfg = crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: false,
    };
    let router = Arc::new(crate::router::ToolRouter::empty());
    let ctx = Arc::new(ToolContext::<crate::tools::Standalone>::new(cfg, router));
    let mut args = json!({
        "schematic": f.path().to_str().unwrap(),
        "text": text, "x": 30.0, "y": 114.3
    });
    if let Some(j) = justify {
        args["justify"] = json!(j);
    }
    let result = (def.handler)(&args, ctx).await.unwrap();
    (std::fs::read_to_string(f.path()).unwrap(), result)
}

async fn add_text(text: &str) -> String {
    add_text_inner(text, None).await.0
}

async fn add_text_justified(text: &str, justify: &str) -> String {
    add_text_inner(text, Some(justify)).await.0
}

async fn add_text_result(text: &str, justify: &str) -> CallToolResult {
    add_text_inner(text, Some(justify)).await.1
}

/// The regression: the text was spliced in at the file's last `)`, which
/// puts it *after* the symbol instances and `sheet_instances`. KiCad 10
/// requires instances last and rejects the whole file — "Failed to load
/// schematic", with no hint as to which element is misplaced.
#[tokio::test]
async fn text_goes_before_the_symbol_instances() {
    let out = add_text("hello").await;
    let text_at = out.find("(text \"hello\"").expect("text written");
    let sym_at = out.find("(symbol\n\t\t(lib_id").expect("instance present");
    let sheets_at = out
        .find("(sheet_instances")
        .expect("sheet_instances present");
    assert!(
        text_at < sym_at && text_at < sheets_at,
        "text must precede symbol instances (text {text_at}, symbol {sym_at})"
    );
    // and it must land after lib_symbols, not inside it
    assert!(text_at > out.find("(lib_symbols").unwrap());
}

/// The other half of the same incident: the content was written with the
/// newline as a literal byte inside the quoted string. KiCad wants the
/// two-character escape and refuses the file otherwise.
#[tokio::test]
async fn multiline_text_escapes_its_newlines() {
    let out = add_text("line one\nline two").await;
    let text_at = out
        .find(r#"(text "line one\nline two""#)
        .expect("newline must be written as an escape, not a raw byte");
    assert!(text_at < out.find("(symbol\n\t\t(lib_id").unwrap());
}

#[tokio::test]
async fn quotes_backslashes_and_tabs_are_escaped() {
    let out = add_text("a \"b\" c\\d\te").await;
    assert!(out.contains(r#"(text "a \"b\" c\\d\te""#), "got:\n{out}");
}

async fn add_text_formatted(text: &str, extra: serde_json::Value) -> (String, CallToolResult) {
    let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
    f.write_all(SCH.as_bytes()).unwrap();
    f.flush().unwrap();

    let def = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "add_schematic_text")
        .unwrap();
    let cfg = crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: false,
    };
    let router = Arc::new(crate::router::ToolRouter::empty());
    let ctx = Arc::new(ToolContext::<crate::tools::Standalone>::new(cfg, router));
    let mut args = json!({
        "schematic": f.path().to_str().unwrap(),
        "text": text, "x": 30.0, "y": 114.3
    });
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    let result = (def.handler)(&args, ctx).await.unwrap();
    (std::fs::read_to_string(f.path()).unwrap(), result)
}

/// Nothing asked for, nothing written: a plain call keeps the font block it
/// always had, so existing callers see no change.
#[tokio::test]
async fn an_unformatted_call_writes_only_the_size() {
    let out = add_text_formatted("plain", json!({})).await.0;
    assert!(
        out.contains("\n\t\t(effects\n\t\t\t(font\n\t\t\t\t(size 1.27 1.27)\n\t\t\t)\n\t\t\t(justify left bottom)\n\t\t)\n"),
        "got:\n{out}"
    );
}

/// KiCad's own order inside `(font …)`: size, thickness, bold, italic,
/// colour. Measured against its bundled demos.
#[tokio::test]
async fn the_font_tokens_are_written_in_kicads_order() {
    let out = add_text_formatted(
        "styled",
        json!({ "bold": true, "italic": true, "thickness": 0.4, "color": [0, 194, 194, 1] }),
    )
    .await
    .0;

    assert!(
        out.contains(
            "(font\n\t\t\t\t(size 1.27 1.27)\n\t\t\t\t(thickness 0.4)\n\t\t\t\t(bold yes)\n\t\t\t\t(italic yes)\n\t\t\t\t(color 0 194 194 1)\n\t\t\t)"
        ),
        "got:\n{out}"
    );
}

/// KiCad writes the flag only when it is on, never `(bold no)`.
#[tokio::test]
async fn a_false_flag_writes_no_token() {
    let out = add_text_formatted("plain", json!({ "bold": false, "italic": false }))
        .await
        .0;
    assert!(!out.contains("bold"), "got:\n{out}");
    assert!(!out.contains("italic"), "got:\n{out}");
}

/// A colour without alpha is meant to be seen, so it defaults to opaque
/// rather than to KiCad's transparent zero.
#[tokio::test]
async fn a_colour_without_alpha_is_opaque() {
    let out = add_text_formatted("red", json!({ "color": [255, 0, 0] }))
        .await
        .0;
    assert!(out.contains("(color 255 0 0 1)"), "got:\n{out}");
}

#[tokio::test]
async fn a_malformed_colour_is_refused() {
    for bad in [
        json!({ "color": [255, 0] }),
        json!({ "color": [300, 0, 0] }),
        json!({ "color": [255, 0, 0, 4] }),
        json!({ "color": [1.5, 0, 0] }),
        json!({ "color": "red" }),
    ] {
        let (out, result) = add_text_formatted("bad", bad.clone()).await;
        assert!(result.is_error, "{bad} must be refused");
        assert!(
            !out.contains("(text \"bad\""),
            "a refused call must write nothing:\n{out}"
        );
    }
}

#[tokio::test]
async fn a_non_positive_thickness_is_refused() {
    let (_, result) = add_text_formatted("bad", json!({ "thickness": 0.0 })).await;
    assert!(result.is_error);
}

/// The reported defect: with no `(justify ...)` KiCad centres the text on
/// `x`, so a long line crosses the left page edge and vanishes from the PDF
/// export while the .kicad_sch still reads as complete.
#[tokio::test]
async fn text_is_left_aligned_by_default() {
    let out = add_text("hello").await;
    assert!(
        out.contains("\n\t\t(effects\n\t\t\t(font\n\t\t\t\t(size 1.27 1.27)\n\t\t\t)\n\t\t\t(justify left bottom)\n\t\t)\n"),
        "got:\n{out}"
    );
}

#[tokio::test]
async fn justify_is_written_as_kicad_orders_it() {
    let out = add_text_justified("hello", "top right").await;
    assert!(
        out.contains("(justify right top)"),
        "horizontal token comes first, got:\n{out}"
    );
}

/// KiCad has no `center` token: centred text is text with no justify at
/// all. This is the pre-change behaviour, still reachable on request.
#[tokio::test]
async fn center_writes_no_justify_token() {
    let out = add_text_justified("hello", "center").await;
    assert!(!out.contains("(justify"), "got:\n{out}");
    assert!(
        out.contains("\n\t\t(effects\n\t\t\t(font\n\t\t\t\t(size 1.27 1.27)\n\t\t\t)\n\t\t)\n"),
        "got:\n{out}"
    );
}

#[tokio::test]
async fn an_unknown_token_is_refused() {
    let result = add_text_result("hello", "middle").await;
    assert!(
        result.is_error,
        "an unknown alignment must not be guessed at"
    );
}

#[tokio::test]
async fn two_tokens_on_one_axis_are_refused() {
    let result = add_text_result("hello", "left right").await;
    assert!(result.is_error);
}

#[test]
fn justify_parsing_covers_the_shapes_kicad_writes() {
    // The five forms present in KiCad 10's own demo projects.
    for (input, expected) in [
        ("left bottom", " (justify left bottom)"),
        ("right bottom", " (justify right bottom)"),
        ("left", " (justify left)"),
        // One axis alone: the other is centred by omission.
        ("bottom", " (justify bottom)"),
        ("left top", " (justify left top)"),
        ("right", " (justify right)"),
    ] {
        assert_eq!(schematic_text_justify(input).unwrap(), expected, "{input}");
    }
    assert_eq!(schematic_text_justify("center").unwrap(), "");
    assert_eq!(
        schematic_text_justify("  BOTTOM  Left ").unwrap(),
        " (justify left bottom)"
    );
    assert!(schematic_text_justify("sideways").is_err());
    assert!(schematic_text_justify("top bottom").is_err());
}

/// KiCad's own serialization, from `batch_connect_kicad10.README.md`.
const KICAD_SHEET: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/batch_connect_kicad10.kicad_sch");

/// #828 through the served dispatch. The coordinates are the float noise
/// older responses reported (#747); KiCad 10.0.6 resaves them, and a
/// rotation of `90.00000000000001`, as `(at 54.61 27.94 90)` (see the
/// README). Nothing else in KiCad's file changes.
#[tokio::test]
async fn the_served_dispatch_writes_the_coordinates_kicad_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sheet.kicad_sch");
    std::fs::write(&path, KICAD_SHEET).unwrap();
    let handler = crate::test_handler(crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds");

    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 828,
            "method": "tools/call",
            "params": {
                "name": "add_schematic_text",
                "arguments": {
                    "schematic": path.display().to_string(),
                    "text": "hi",
                    "x": 54.60999999999999,
                    "y": 27.939999999999998,
                    "rotation": 90.00000000000001
                }
            }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    assert_ne!(result["isError"], json!(true), "{result}");
    // The response echoes the caller's values, as #807 left them.
    let body: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["x"], json!(54.60999999999999), "{body}");
    assert_eq!(body["rotation"], json!(90.00000000000001), "{body}");

    let after = std::fs::read_to_string(&path).unwrap();
    let start = after.find("(text \"hi\"").expect("text written");
    let (_, end) = copperpour_sexp::writer::find_balanced_block(&after, start).unwrap();
    assert!(
        after[start..end]
            .starts_with("(text \"hi\"\n\t\t(exclude_from_sim no)\n\t\t(at 54.61 27.94 90)\n"),
        "{}",
        &after[start..end]
    );
    // The splice adds a newline and indent before the block.
    let rest = format!("{}{}", &after[..start - "\n\t".len()], &after[end..]);
    assert_eq!(rest, KICAD_SHEET, "KiCad's own content is unchanged");
    // KiCad's next save has nothing to lay out again.
    assert_eq!(copperpour_sexp::prettify(&after), after);
}

/// `1.8e303` is finite, but rounding scales it past `f64::MAX`, and the
/// `inf` it becomes is not a number KiCad can load. Refused unwritten.
#[tokio::test]
async fn a_coordinate_rounding_cannot_represent_is_refused() {
    let (out, result) = add_text_formatted("hi", json!({ "x": 1.8e303 })).await;
    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(out, SCH, "nothing is written");
}

/// The readback against the file the bug wrote: the noisy `(at …)` is not
/// the position requested, and KiCad's resave of it is.
#[test]
fn text_landed_reads_the_written_position() {
    let block = |at: &str| {
        format!(
            "(kicad_sch (text \"hi\" (at {at}) (effects (font (size 1.27 1.27))) (uuid \"t1\")))"
        )
    };
    let at = [54.61, 27.94, 0.0];
    let noisy = block("54.60999999999999 27.939999999999998 0");
    assert!(super::text_landed(&noisy, "t1", at).is_err());
    assert_eq!(
        super::text_landed(&block("54.61 27.94 0"), "t1", at),
        Ok(())
    );
    assert!(super::text_landed(&block("54.61 27.94 0"), "t2", at).is_err());
}
