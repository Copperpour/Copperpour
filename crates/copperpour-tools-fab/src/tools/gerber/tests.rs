use super::*;
use crate::tools::ServerConfig;
use copperpour_tool_api::mcp::handler::McpHandler;
use copperpour_tool_api::test_support::{fixture_path, served_call};
use serde_json::{Value, json};
use std::path::PathBuf;

fn gerber_fixture(name: &str) -> PathBuf {
    fixture_path(format!("gerber_kicad11/{name}"))
}

#[cfg(unix)]
fn read_fixture_text(name: &str) -> String {
    std::fs::read_to_string(gerber_fixture(name)).unwrap()
}

fn read_fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(gerber_fixture(name)).unwrap()
}

async fn make_handler(kicad_cli: String) -> McpHandler {
    crate::test_handler(ServerConfig {
        kicad_cli,
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn call_served(
    handler: &McpHandler,
    tool: &str,
    args: Value,
) -> (bool, Value, Option<crate::mcp::protocol::ToolContent>) {
    let result = served_call(handler, tool, args).await;
    let is_error = result.is_error;
    let text = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text,
        other => panic!("expected text content, got {other:?}"),
    };
    let body: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({ "raw": text }));
    let image = result.content.get(1).cloned();
    (is_error, body, image)
}

#[cfg(unix)]
fn image_data(image: Option<crate::mcp::protocol::ToolContent>) -> (String, String) {
    match image.expect("expected inline PNG image block") {
        crate::mcp::protocol::ToolContent::Image { data, mime_type } => (data, mime_type),
        other => panic!("expected image content, got {other:?}"),
    }
}

#[cfg(unix)]
struct FakeCli {
    _dir: tempfile::TempDir,
    cli: PathBuf,
    log: PathBuf,
}

#[cfg(unix)]
impl FakeCli {
    fn new(body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("argv.log");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{body}\n",
            log.display()
        );
        let cli = cli::test_support::write_script(dir.path(), "kicad-cli", &script, "");
        Self {
            _dir: dir,
            cli,
            log,
        }
    }

    fn path(&self) -> String {
        self.cli.display().to_string()
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(ToOwned::to_owned)
            .collect()
    }
}

#[cfg(unix)]
fn copy_arg_script(fixture_name: &str) -> String {
    let path = gerber_fixture(fixture_name);
    format!(
        "prev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--output\" ]; then cp '{}' \"$arg\"; fi\n  prev=\"$arg\"\ndone",
        path.display()
    )
}

#[cfg(unix)]
fn cat_fixture(fixture_name: &str) -> String {
    format!("cat '{}'", gerber_fixture(fixture_name).display())
}

// ─── Cross-platform validation & parsing tests ───────────────────────────────

#[test]
fn parse_png_dimensions_reads_real_kicad_pngs_and_rejects_bad_bytes() {
    // From gerber_kicad11/README.md: render_f_cu.png is 160x66, diff_no_align.png is 330x115.
    assert_eq!(
        parse_png_dimensions(&read_fixture_bytes("render_f_cu.png")).unwrap(),
        (160, 66)
    );
    assert_eq!(
        parse_png_dimensions(&read_fixture_bytes("diff_no_align.png")).unwrap(),
        (330, 115)
    );
    assert!(parse_png_dimensions(b"\x89PNG\r\n\x1a\n").is_err());
    assert!(parse_png_dimensions(b"not a png at all, definitely longer than 24 bytes").is_err());
    let mut bad_ihdr = read_fixture_bytes("render_f_cu.png");
    bad_ihdr[8..12].copy_from_slice(&12u32.to_be_bytes());
    assert!(parse_png_dimensions(&bad_ihdr).is_err());
    let mut bad_dim = read_fixture_bytes("render_f_cu.png");
    bad_dim[16..20].copy_from_slice(&0u32.to_be_bytes());
    assert!(parse_png_dimensions(&bad_dim).is_err());
}

#[test]
fn validate_hex_color_requires_hash_and_six_hex_digits() {
    assert_eq!(
        validate_hex_color("foreground", "#00ffAA").unwrap(),
        "#00ffAA"
    );
    for bad in ["00ffAA", "#fff", "#12345G", "#1234567", "red", ""] {
        let refusal = validate_hex_color("foreground", bad).unwrap_err();
        assert!(refusal.is_error);
        let text = match &refusal.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text,
            _ => panic!("expected text content"),
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "foreground");
    }
}

#[tokio::test]
async fn missing_and_directory_inputs_refuse_before_running_kicad_cli() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist.gtl");
    let valid = gerber_fixture("board1-F_Cu.gtl");
    let handler = make_handler(String::new()).await;

    for (tool, args) in [
        (TOOL_INFO, json!({ "file": missing })),
        (
            TOOL_COMPARE,
            json!({ "reference_file": missing, "comparison_file": valid }),
        ),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": missing }),
        ),
        (TOOL_RENDER, json!({ "file": missing })),
    ] {
        let (is_error, body, _) = call_served(&handler, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
    }

    for (tool, args) in [
        (TOOL_INFO, json!({ "file": dir.path() })),
        (
            TOOL_COMPARE,
            json!({ "reference_file": dir.path(), "comparison_file": valid }),
        ),
        (TOOL_RENDER, json!({ "file": dir.path() })),
    ] {
        let (is_error, body, _) = call_served(&handler, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
    }
}

#[tokio::test]
async fn invalid_arguments_are_refused_with_field_name() {
    let valid = gerber_fixture("board1-F_Cu.gtl");
    let handler = make_handler(String::new()).await;

    for (tool, args, expected_field) in [
        (TOOL_INFO, json!({ "file": valid, "units": "cm" }), "units"),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid, "tolerance_nm": -1 }),
            "tolerance_nm",
        ),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid, "tolerance_nm": 2_147_483_648u64 }),
            "tolerance_nm",
        ),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid, "dpi": 300.5 }),
            "dpi",
        ),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid, "dpi": -1.0 }),
            "dpi",
        ),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid, "dpi": 5 }),
            "dpi",
        ),
        (
            TOOL_RENDER,
            json!({ "file": valid, "foreground": "notacolor" }),
            "foreground",
        ),
        (
            TOOL_RENDER,
            json!({ "file": valid, "transparent": true, "background": "#000000" }),
            "background",
        ),
        (
            TOOL_RENDER,
            json!({ "file": valid, "width_px": 5000 }),
            "width_px",
        ),
        (
            TOOL_RENDER,
            json!({ "file": valid, "height_px": 0 }),
            "height_px",
        ),
        (
            TOOL_RENDER,
            json!({ "file": valid, "viewport": { "origin_x": 0, "origin_y": 0, "width": 0, "height": 10 } }),
            "viewport.width",
        ),
        (
            TOOL_RENDER,
            json!({ "file": valid, "viewport": { "origin_x": 0, "origin_y": 0, "width": 10, "height": -1 } }),
            "viewport.height",
        ),
        (
            TOOL_RENDER,
            json!({ "file": valid, "viewport": { "origin_x": 0, "origin_y": 1e308, "width": 10, "height": 1e308 } }),
            "viewport.origin_y",
        ),
    ] {
        let (is_error, body, _) = call_served(&handler, tool, args).await;
        assert!(is_error, "{tool} ({expected_field}): {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
        assert!(
            body["error"]["field"]
                .as_str()
                .is_some_and(|f| f.contains(expected_field)),
            "expected field containing '{expected_field}', got {body}"
        );
    }
}

#[test]
fn integral_float_numbers_are_accepted_and_fractions_rejected() {
    let args = json!({ "dpi": 300.0, "width_px": 1e2, "tolerance_nm": 250.0 });
    assert_eq!(
        parse_bounded_u32(&args, "dpi", DEFAULT_DPI, MIN_DPI, MAX_DPI).unwrap(),
        300
    );
    assert_eq!(
        parse_opt_bounded_u32(&args, "width_px", MIN_DIMENSION_PX, MAX_DIMENSION_PX).unwrap(),
        Some(100)
    );
    assert_eq!(
        parse_bounded_u64(&args, "tolerance_nm", 0, MAX_TOLERANCE_NM).unwrap(),
        250
    );

    let bad = json!({ "dpi": 300.5, "tolerance_nm": 2_147_483_648.0 });
    assert!(parse_bounded_u32(&bad, "dpi", DEFAULT_DPI, MIN_DPI, MAX_DPI).is_err());
    assert!(parse_bounded_u64(&bad, "tolerance_nm", 0, MAX_TOLERANCE_NM).is_err());
}

// ─── Served tests with fake KiCad 11 / 10 CLI ────────────────────────────────

#[cfg(unix)]
#[tokio::test]
async fn kicad_10_returns_unsupported_capability_without_calling_gerber() {
    let fake = FakeCli::new("echo 10.0.9");
    let valid = gerber_fixture("board1-F_Cu.gtl");
    let handler = make_handler(fake.path()).await;

    for (tool, args) in [
        (TOOL_INFO, json!({ "file": valid })),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid }),
        ),
        (TOOL_RENDER, json!({ "file": valid })),
    ] {
        let (is_error, body, _) = call_served(&handler, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "unsupported_capability", "{body}");
        assert_eq!(body["error"]["capability"], tool, "{body}");
        assert_eq!(body["error"]["kicad_version"], "10.0.9", "{body}");
    }

    assert!(fake.calls().iter().all(|c| c == "version"));
}

#[cfg(unix)]
#[tokio::test]
async fn missing_kicad_cli_returns_plan_blocked_and_version_error_is_handler_error() {
    let valid = gerber_fixture("board1-F_Cu.gtl");
    let missing_cli = "/nonexistent/copperpour-test-kicad-cli";
    let handler = make_handler(missing_cli.into()).await;

    for (tool, args) in [
        (TOOL_INFO, json!({ "file": valid })),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid }),
        ),
        (TOOL_RENDER, json!({ "file": valid })),
    ] {
        let (is_error, body, _) = call_served(&handler, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], tool, "{body}");
    }

    let failing = FakeCli::new("echo boom >&2; exit 7");
    let fail_handler = make_handler(failing.path()).await;
    let (is_error, body, _) = call_served(&fail_handler, TOOL_INFO, json!({ "file": valid })).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");

    // Empty / unparseable version output is refused as unsupported_capability.
    let empty_ver = FakeCli::new("printf ''");
    let empty_ver_handler = make_handler(empty_ver.path()).await;
    let (is_error, body, _) =
        call_served(&empty_ver_handler, TOOL_INFO, json!({ "file": valid })).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "unsupported_capability", "{body}");
    assert!(body["error"]["kicad_version"].is_null(), "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn get_gerber_info_returns_oracle_metrics_for_gerber_inch_drl_and_empty() {
    let f_cu = gerber_fixture("board1-F_Cu.gtl");
    let drl = gerber_fixture("board1.drl");
    let empty = gerber_fixture("empty-B_Cu.gbl");

    let script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           *'--units inch'*'board1-F_Cu.gtl'*) {} ;;\n\
           *'board1-F_Cu.gtl'*) {} ;;\n\
           *'board1.drl'*) {} ;;\n\
           *'empty-B_Cu.gbl'*) {} ;;\n\
           *) echo unexpected: \"$*\" >&2; exit 9 ;;\n\
         esac",
        cat_fixture("info_f_cu_inch.json"),
        cat_fixture("info_f_cu_mm.json"),
        cat_fixture("info_drl_mm.json"),
        cat_fixture("info_empty_mm.json"),
    );
    let fake = FakeCli::new(&script);
    let handler = make_handler(fake.path()).await;

    let (is_error, body, _) = call_served(&handler, TOOL_INFO, json!({ "file": f_cu })).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["type"], "Gerber");
    assert_eq!(body["units"], "mm");
    assert_eq!(body["area_units"], "mm^2");
    assert_eq!(body["item_count"], 8);
    assert_eq!(body["aperture_count"], 3);
    assert_eq!(body["is_empty"], false);
    assert!((body["copper_area"].as_f64().unwrap() - 11.490486561200001).abs() < 1e-12);
    assert_eq!(body["kicad_version"], "11.0.0");

    let (is_error, inch, _) = call_served(
        &handler,
        TOOL_INFO,
        json!({ "file": f_cu, "units": "inch" }),
    )
    .await;
    assert!(!is_error, "{inch}");
    assert_eq!(inch["units"], "in");
    assert_eq!(inch["area_units"], "in^2");
    assert!((inch["copper_area"].as_f64().unwrap() - 0.017810289790439582).abs() < 1e-12);

    let (is_error, drl_body, _) = call_served(&handler, TOOL_INFO, json!({ "file": drl })).await;
    assert!(!is_error, "{drl_body}");
    assert_eq!(drl_body["type"], "Excellon Drill");
    assert_eq!(drl_body["item_count"], 4);

    let (is_error, empty_body, _) =
        call_served(&handler, TOOL_INFO, json!({ "file": empty })).await;
    assert!(!is_error, "{empty_body}");
    assert_eq!(empty_body["item_count"], 0);
    assert_eq!(empty_body["is_empty"], true);
    assert_eq!(empty_body["copper_area"], 0.0);

    assert!(
        fake.calls()
            .iter()
            .filter(|c| c.starts_with("gerber info"))
            .all(|c| c.contains("--strict") && c.contains("--area") && c.contains("--format json"))
    );
}

#[cfg(unix)]
#[tokio::test]
async fn compare_gerbers_defaults_to_no_align_and_handles_additions_removals_and_images() {
    let b1 = gerber_fixture("board1-F_Cu.gtl");
    let b2 = gerber_fixture("board2-F_Cu.gtl");
    let empty = gerber_fixture("empty-B_Cu.gbl");

    let mut removal_only: Value =
        serde_json::from_str(&read_fixture_text("diff_no_align.json")).unwrap();
    removal_only["additions"] = json!({ "area": 0.0, "percent": 0.0 });
    removal_only["removals"] = json!({ "area": 2.6804175838, "percent": 18.91 });
    removal_only["net_change"] = json!({ "area": -2.6804175838, "percent": -18.91 });
    let removal_only_str = serde_json::to_string(&removal_only).unwrap();

    let script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           *'--format png'*'--no-align'*) {} ;;\n\
           *'--format json'*'--no-align'*'empty-B_Cu.gbl'*'board1-F_Cu.gtl'*) {} ;;\n\
           *'--format json'*'--no-align'*'board2-F_Cu.gtl'*'board1-F_Cu.gtl'*) printf '%s\\n' '{}' ;;\n\
           *'--format json'*'--no-align'*'board1-F_Cu.gtl'*'board2-F_Cu.gtl'*) {} ;;\n\
           *'--format json'*'--no-align'*'board1-F_Cu.gtl'*'board1-F_Cu.gtl'*) {} ;;\n\
           *'--format json'*'board1-F_Cu.gtl'*'board2-F_Cu.gtl'*) {} ;;\n\
           *) echo unexpected: \"$*\" >&2; exit 9 ;;\n\
         esac",
        copy_arg_script("diff_no_align.png"),
        cat_fixture("diff_empty_vs_nonempty.json"),
        removal_only_str.replace('\'', "'\\''"),
        cat_fixture("diff_no_align.json"),
        cat_fixture("diff_identical.json"),
        cat_fixture("diff_aligned.json"),
    );
    let fake = FakeCli::new(&script);
    let handler = make_handler(fake.path()).await;

    // Default (no-align, addition-only).
    let (is_error, no_align, image) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({ "reference_file": b1, "comparison_file": b2 }),
    )
    .await;
    assert!(!is_error, "{no_align}");
    assert!(image.is_none());
    assert_eq!(no_align["align_bounding_boxes"], false);
    assert_eq!(no_align["has_differences"], true);
    assert_eq!(no_align["identical"], false);
    assert!((no_align["overlap_area"].as_f64().unwrap() - 11.490486561200001).abs() < 1e-12);
    assert_eq!(no_align["removals"]["area"], 0.0);

    // Explicit align_bounding_boxes: true omits --no-align.
    let (is_error, aligned, _) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({
            "reference_file": b1,
            "comparison_file": b2,
            "align_bounding_boxes": true
        }),
    )
    .await;
    assert!(!is_error, "{aligned}");
    assert_eq!(aligned["align_bounding_boxes"], true);
    assert_eq!(aligned["overlap_area"], 0.0);
    assert!((aligned["removals"]["area"].as_f64().unwrap() - 11.490486561200001).abs() < 1e-12);

    // Removal-only diff (exercises second disjunct of has_differences).
    let (is_error, removed, _) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({ "reference_file": b2, "comparison_file": b1 }),
    )
    .await;
    assert!(!is_error, "{removed}");
    assert_eq!(removed["has_differences"], true);
    assert_eq!(removed["identical"], false);

    // Identical files.
    let (is_error, same, _) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({ "reference_file": b1, "comparison_file": b1 }),
    )
    .await;
    assert!(!is_error, "{same}");
    assert_eq!(same["has_differences"], false);
    assert_eq!(same["identical"], true);

    // Empty vs non-empty: KiCad reports within_threshold=true, 0%, but we report difference.
    let (is_error, empty_diff, _) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({ "reference_file": empty, "comparison_file": b1 }),
    )
    .await;
    assert!(!is_error, "{empty_diff}");
    assert_eq!(empty_diff["within_threshold"], true);
    assert_eq!(empty_diff["total_diff_percent"], 0.0);
    assert_eq!(empty_diff["has_differences"], true);
    assert_eq!(empty_diff["identical"], false);

    // With inline diff image.
    let (is_error, with_img, image) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({
            "reference_file": b1,
            "comparison_file": b2,
            "include_diff_image": true,
            "dpi": 72,
            "antialias": false,
            "transparent": true
        }),
    )
    .await;
    assert!(!is_error, "{with_img}");
    assert_eq!(with_img["diff_image"]["width_px"], 330);
    assert_eq!(with_img["diff_image"]["height_px"], 115);
    assert_eq!(with_img["diff_image"]["dpi"], 72);
    assert_eq!(with_img["diff_image"]["antialias"], false);
    assert_eq!(with_img["diff_image"]["transparent"], true);
    let (data, mime) = image_data(image);
    assert_eq!(mime, "image/png");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    assert_eq!(decoded, read_fixture_bytes("diff_no_align.png"));

    let calls = fake.calls();
    assert!(calls.iter().any(|c| c.contains("--no-align")
        && c.contains("--no-antialias")
        && c.contains("--transparent")));

    // Aligned diff with image omits --no-align on the PNG invocation too.
    let align_script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           *'--format png'*) {} ;;\n\
           *'--format json'*) {} ;;\n\
         esac",
        copy_arg_script("diff_no_align.png"),
        cat_fixture("diff_aligned.json"),
    );
    let fake_align = FakeCli::new(&align_script);
    let handler_align = make_handler(fake_align.path()).await;
    let (is_error, _, _) = call_served(
        &handler_align,
        TOOL_COMPARE,
        json!({
            "reference_file": b1,
            "comparison_file": b2,
            "align_bounding_boxes": true,
            "include_diff_image": true
        }),
    )
    .await;
    assert!(!is_error);
    let png_call = fake_align
        .calls()
        .into_iter()
        .find(|c| c.contains("--format png"))
        .unwrap();
    assert!(!png_call.contains("--no-align"), "{png_call}");
}

#[cfg(unix)]
#[tokio::test]
async fn compare_gerbers_empty_pair_with_image_returns_plan_blocked() {
    let empty = gerber_fixture("empty-B_Cu.gbl");
    let empty_json = json!({
        "reference_file": "empty-B_Cu.gbl",
        "comparison_file": "empty-B_Cu.gbl",
        "units": "mm",
        "reference": { "area": 0.0 },
        "comparison": { "area": 0.0 },
        "overlap": { "area": 0.0 },
        "additions": { "area": 0.0, "percent": 0.0 },
        "removals": { "area": 0.0, "percent": 0.0 },
        "net_change": { "area": 0.0, "percent": 0.0 },
        "total_diff_percent": 0.0,
        "max_diff_percent": 0.0,
        "within_threshold": true
    })
    .to_string();
    let script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           *'--format json'*) printf '%s\\n' '{}' ;;\n\
           *'--format png'*) echo 'Failed to write PNG: diff.png' >&2; exit 2 ;;\n\
         esac",
        empty_json.replace('\'', "'\\''")
    );
    let fake = FakeCli::new(&script);
    let handler = make_handler(fake.path()).await;

    let (is_error, body, _) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({
            "reference_file": empty,
            "comparison_file": empty,
            "include_diff_image": true
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], TOOL_COMPARE, "{body}");
    // Zero area does not mean zero items: a clear-polarity flash has one.
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("neither file has any copper area"),
        "{body}"
    );

    // A failed PNG write for files with copper is not blamed on empty inputs.
    let nonempty_script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           *'--format json'*) {} ;;\n\
           *'--format png'*) echo 'Failed to write PNG: diff.png' >&2; exit 2 ;;\n\
         esac",
        cat_fixture("diff_no_align.json")
    );
    let fake_nonempty = FakeCli::new(&nonempty_script);
    let handler_nonempty = make_handler(fake_nonempty.path()).await;
    let (is_error, body, _) = call_served(
        &handler_nonempty,
        TOOL_COMPARE,
        json!({
            "reference_file": gerber_fixture("board1-F_Cu.gtl"),
            "comparison_file": gerber_fixture("board2-F_Cu.gtl"),
            "include_diff_image": true
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Failed to write PNG"),
        "{body}"
    );

    // Unrelated exit-2 diagnostic on empty pair stays handler_error.
    let other_script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           *'--format json'*) printf '%s\\n' '{}' ;;\n\
           *'--format png'*) echo 'Out of memory' >&2; exit 2 ;;\n\
         esac",
        empty_json.replace('\'', "'\\''")
    );
    let fake_other = FakeCli::new(&other_script);
    let handler_other = make_handler(fake_other.path()).await;
    let (is_error, body, _) = call_served(
        &handler_other,
        TOOL_COMPARE,
        json!({
            "reference_file": empty,
            "comparison_file": empty,
            "include_diff_image": true
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn render_gerber_png_returns_actual_dimensions_and_passes_options() {
    let b1 = gerber_fixture("board1-F_Cu.gtl");
    let script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         {}",
        copy_arg_script("render_f_cu.png")
    );
    let fake = FakeCli::new(&script);
    let handler = make_handler(fake.path()).await;

    // Request width_px=500, verify actual PNG IHDR dimensions (160x66) are returned, not echoed.
    let (is_error, body, image) = call_served(
        &handler,
        TOOL_RENDER,
        json!({
            "file": b1,
            "width_px": 500,
            "height_px": 300,
            "antialias": false,
            "foreground": "#00FF00",
            "background": "#111111",
            "viewport": {
                "units": "mils",
                "origin_x": 100,
                "origin_y": 200,
                "width": 500,
                "height": 250
            }
        }),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(body["width_px"], 160);
    assert_eq!(body["height_px"], 66);
    assert_eq!(body["requested_width_px"], 500);
    assert_eq!(body["requested_height_px"], 300);
    assert!(body.get("dpi").is_none());
    assert_eq!(body["foreground"], "#00FF00");
    assert_eq!(body["background"], "#111111");
    assert_eq!(body["viewport"]["units"], "mils");
    let (data, mime) = image_data(image);
    assert_eq!(mime, "image/png");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    assert_eq!(decoded, read_fixture_bytes("render_f_cu.png"));

    let call = fake
        .calls()
        .into_iter()
        .find(|c| c.starts_with("gerber convert"))
        .unwrap();
    assert!(call.contains("--strict"));
    assert!(call.contains("--width 500"));
    assert!(call.contains("--height 300"));
    assert!(call.contains("--no-antialias"));
    assert!(call.contains("--foreground #00FF00"));
    assert!(call.contains("--background #111111"));
    assert!(call.contains("--units mils"));
    assert!(call.contains("--window-width 500"));
}

/// KiCad renders `board1-F_Cu.gtl` cropped to its own bounding box byte for byte
/// like the uncropped `render_f_cu.png` (gerber_kicad11/README.md), but only with
/// the lower edge at the file's Y -50.25. The fake serves that image for no other
/// window.
#[cfg(unix)]
#[tokio::test]
async fn bounding_box_from_info_is_a_viewport_that_draws_the_pads() {
    let b1 = gerber_fixture("board1-F_Cu.gtl");
    let script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           'gerber info '*) {} ;;\n\
           *'--units mm --origin-x 99.2 --origin-y -50.25 --window-width 26.65001 --window-height 11.10001'*) {} ;;\n\
           *) echo unexpected: \"$*\" >&2; exit 9 ;;\n\
         esac",
        cat_fixture("info_f_cu_mm.json"),
        copy_arg_script("render_f_cu.png"),
    );
    let fake = FakeCli::new(&script);
    let handler = make_handler(fake.path()).await;

    let (is_error, info, _) = call_served(&handler, TOOL_INFO, json!({ "file": b1 })).await;
    assert!(!is_error, "{info}");
    let viewport = info["bounding_box"].clone();
    let (is_error, body, image) = call_served(
        &handler,
        TOOL_RENDER,
        json!({ "file": b1, "width_px": 160, "viewport": viewport }),
    )
    .await;
    assert!(!is_error, "{body}");
    for key in ["origin_x", "origin_y", "width", "height"] {
        assert_eq!(body["viewport"][key], viewport[key], "{key}: {body}");
    }
    let (data, _) = image_data(image);
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    assert_eq!(decoded, read_fixture_bytes("render_f_cu.png"));
}

#[cfg(unix)]
#[tokio::test]
async fn render_gerber_png_disambiguates_empty_file_from_corrupt_file_on_exit_2() {
    let empty = gerber_fixture("empty-B_Cu.gbl");
    let bad = gerber_fixture("board1-F_Cu.gtl");

    // Case 1: valid empty file (exit 2 "no draw items" -> gerber info returns item_count 0 -> plan_blocked).
    let empty_script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         if [ \"$2\" = convert ]; then echo 'Gerber file contains no draw items' >&2; exit 2; fi\n\
         {}",
        cat_fixture("info_empty_mm.json")
    );
    let fake_empty = FakeCli::new(&empty_script);
    let handler_empty = make_handler(fake_empty.path()).await;
    let (is_error, body, _) =
        call_served(&handler_empty, TOOL_RENDER, json!({ "file": empty })).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("0 draw items"),
        "{body}"
    );

    // Case 2: corrupt file (exit 2 "no draw items" -> gerber info --strict exits 3 -> malformed_file).
    let corrupt_script = "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         if [ \"$2\" = convert ]; then echo 'Gerber file contains no draw items' >&2; exit 2; fi\n\
         echo 'Unexpected char 0x6E (n)' >&2; exit 3";
    let fake_corrupt = FakeCli::new(corrupt_script);
    let handler_corrupt = make_handler(fake_corrupt.path()).await;
    let (is_error, body, _) =
        call_served(&handler_corrupt, TOOL_RENDER, json!({ "file": bad })).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");

    // Case 3: probe fails with non-exit-3 error — preserve original render error diagnostic.
    let probe_fail_script = "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         if [ \"$2\" = convert ]; then echo 'Gerber file contains no draw items' >&2; exit 2; fi\n\
         echo 'probe boom' >&2; exit 5";
    let fake_probe_fail = FakeCli::new(probe_fail_script);
    let handler_probe_fail = make_handler(fake_probe_fail.path()).await;
    let (is_error, body, _) =
        call_served(&handler_probe_fail, TOOL_RENDER, json!({ "file": bad })).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let msg = body["message"].as_str().unwrap();
    assert!(msg.contains("no draw items"), "{msg}");
    assert!(
        msg.contains("follow-up gerber info probe also failed"),
        "{msg}"
    );

    // Case 4: the probe finds draw items, so the file is not reported as empty.
    let has_items_script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         if [ \"$2\" = convert ]; then echo 'Gerber file contains no draw items' >&2; exit 2; fi\n\
         {}",
        cat_fixture("info_f_cu_mm.json")
    );
    let fake_has_items = FakeCli::new(&has_items_script);
    let handler_has_items = make_handler(fake_has_items.path()).await;
    let (is_error, body, _) =
        call_served(&handler_has_items, TOOL_RENDER, json!({ "file": bad })).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("no draw items"),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn malformed_gerber_and_truncated_png_return_expected_errors() {
    let valid = gerber_fixture("board1-F_Cu.gtl");
    let bad_script = "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         echo 'Unexpected char 0x6E (n)' >&2; exit 3";
    let fake_bad = FakeCli::new(bad_script);
    let handler_bad = make_handler(fake_bad.path()).await;

    for (tool, args) in [
        (TOOL_INFO, json!({ "file": valid })),
        (
            TOOL_COMPARE,
            json!({ "reference_file": valid, "comparison_file": valid }),
        ),
        (TOOL_RENDER, json!({ "file": valid })),
    ] {
        let (is_error, body, _) = call_served(&handler_bad, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
    }

    // Truncated PNG output returns handler_error rather than panicking or echoing dims.
    let trunc_script = "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         prev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--output\" ]; then printf 'bad' > \"$arg\"; fi\n  prev=\"$arg\"\ndone";
    let fake_trunc = FakeCli::new(trunc_script);
    let handler_trunc = make_handler(fake_trunc.path()).await;
    let (is_error, body, _) = call_served(
        &handler_trunc,
        TOOL_RENDER,
        json!({ "file": valid, "width_px": 400 }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
}

/// Only exit 3 proves a malformed input, and only "no draw items" an empty render.
#[cfg(unix)]
#[tokio::test]
async fn other_gerber_command_failures_return_handler_error_with_diagnostics() {
    let valid = gerber_fixture("board1-F_Cu.gtl");
    for (tool, subcommand, code, args) in [
        (TOOL_INFO, "info", 1, json!({ "file": valid })),
        (
            TOOL_COMPARE,
            "diff",
            1,
            json!({ "reference_file": valid, "comparison_file": valid }),
        ),
        (TOOL_RENDER, "convert", 1, json!({ "file": valid })),
        (TOOL_RENDER, "convert", 2, json!({ "file": valid })),
    ] {
        // Any other subcommand, such as a follow-up probe, reports a malformed file.
        let fake = FakeCli::new(&format!(
            "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
             if [ \"$2\" = {subcommand} ]; then echo '{subcommand} boom' >&2; exit {code}; fi\n\
             echo 'Unexpected char 0x6E (n)' >&2; exit 3"
        ));
        let handler = make_handler(fake.path()).await;
        let (is_error, body, _) = call_served(&handler, tool, args).await;
        assert!(is_error, "{tool} exit {code}: {body}");
        assert_eq!(
            body["error"]["kind"], "handler_error",
            "{tool} exit {code}: {body}"
        );
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains(&format!("{subcommand} boom")),
            "{tool} exit {code}: {message}"
        );
    }
}

/// The PNG pass reads the inputs again, so one can turn malformed after the JSON pass.
#[cfg(unix)]
#[tokio::test]
async fn compare_gerbers_names_an_input_malformed_by_the_png_pass() {
    let reference = gerber_fixture("board1-F_Cu.gtl");
    let comparison = gerber_fixture("board2-F_Cu.gtl");
    let fake = FakeCli::new(&format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           *'--format png'*|'gerber info '*board2-F_Cu.gtl) echo 'Unexpected char 0x6E (n)' >&2; exit 3 ;;\n\
           'gerber info '*) {} ;;\n\
           *) {} ;;\n\
         esac",
        cat_fixture("info_f_cu_mm.json"),
        cat_fixture("diff_no_align.json"),
    ));
    let handler = make_handler(fake.path()).await;
    let (is_error, body, _) = call_served(
        &handler,
        TOOL_COMPARE,
        json!({
            "reference_file": reference,
            "comparison_file": comparison,
            "include_diff_image": true
        }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(
        body["error"]["path"],
        copperpour_sexp::paths::display_path(&comparison),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn invalid_gerber_json_returns_handler_error() {
    let valid = gerber_fixture("board1-F_Cu.gtl");
    let fake = FakeCli::new(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         echo 'not json'",
    );
    let handler = make_handler(fake.path()).await;
    for (tool, subcommand, args) in [
        (TOOL_INFO, "info", json!({ "file": valid })),
        (
            TOOL_COMPARE,
            "diff",
            json!({ "reference_file": valid, "comparison_file": valid }),
        ),
    ] {
        let (is_error, body, _) = call_served(&handler, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{tool}: {body}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains(&format!("gerber {subcommand} returned invalid JSON")),
            "{tool}: {message}"
        );
    }
}

/// KiCad 11.0.0-rc1 `gerber diff --strict` prints the parser diagnostics of the bad
/// file and exits 3, naming neither input (gerber_kicad11/README.md).
#[cfg(unix)]
#[tokio::test]
async fn compare_gerbers_names_the_malformed_input() {
    let dir = tempfile::tempdir().unwrap();
    let [good, bad_a, bad_b, crash] =
        ["good.gbr", "bad_a.gbr", "bad_b.gbr", "crash.gbr"].map(|n| {
            let path = dir.path().join(n);
            std::fs::write(&path, "not a gerber file\n").unwrap();
            path
        });
    let script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$*\" in\n\
           'gerber info '*good.gbr) {} ;;\n\
           'gerber info '*crash.gbr) echo 'probe boom' >&2; exit 5 ;;\n\
           *) echo 'Unexpected char 0x6E (n)' >&2; exit 3 ;;\n\
         esac",
        cat_fixture("info_f_cu_mm.json"),
    );
    let fake = FakeCli::new(&script);
    let handler = make_handler(fake.path()).await;

    for (reference, comparison, malformed, label, other) in [
        (&bad_a, &good, &bad_a, "reference_file", None),
        (&good, &bad_a, &bad_a, "comparison_file", None),
        (&bad_a, &bad_b, &bad_a, "reference_file", Some(&bad_b)),
        (&bad_a, &crash, &bad_a, "reference_file", None),
    ] {
        let (is_error, body, _) = call_served(
            &handler,
            TOOL_COMPARE,
            json!({ "reference_file": reference, "comparison_file": comparison }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert_eq!(
            body["error"]["path"],
            copperpour_sexp::paths::display_path(malformed),
            "{body}"
        );
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(label), "{message}");
        assert_eq!(
            message.contains("is malformed too"),
            other.is_some(),
            "{message}"
        );
        if let Some(other) = other {
            assert!(message.contains(&other.display().to_string()), "{message}");
        }
    }

    // Neither probe proves a malformed file: no path is guessed.
    for (reference, comparison, expected) in [
        (&good, &good, "could not be identified"),
        (&good, &crash, "probe boom"),
    ] {
        let (is_error, body, _) = call_served(
            &handler,
            TOOL_COMPARE,
            json!({ "reference_file": reference, "comparison_file": comparison }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(expected), "{message}");
        assert!(message.contains("Unexpected char 0x6E"), "{message}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn all_three_tools_run_through_call_tool_with_writes_disabled() {
    let b1 = gerber_fixture("board1-F_Cu.gtl");
    let b2 = gerber_fixture("board2-F_Cu.gtl");
    let script = format!(
        "if [ \"$1\" = version ]; then echo 11.0.0; exit 0; fi\n\
         case \"$2\" in\n\
           info) {} ;;\n\
           diff) {} ;;\n\
           convert) {} ;;\n\
         esac",
        cat_fixture("info_f_cu_mm.json"),
        cat_fixture("diff_no_align.json"),
        copy_arg_script("render_f_cu.png"),
    );
    let fake = FakeCli::new(&script);
    let handler = make_handler(fake.path()).await;

    for (target, arguments) in [
        (TOOL_INFO, json!({ "file": b1 })),
        (
            TOOL_COMPARE,
            json!({ "reference_file": b1, "comparison_file": b2 }),
        ),
        (TOOL_RENDER, json!({ "file": b1 })),
    ] {
        let (is_error, body, _) = call_served(
            &handler,
            "call_tool",
            json!({ "name": target, "arguments": arguments }),
        )
        .await;
        assert!(!is_error, "{target} via call_tool failed: {body}");
    }
}
