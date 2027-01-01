use super::*;
use crate::mcp::error::extract_error_kind;
use crate::tools::cli::test_support::{noop_cli, write_script};
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use std::path::PathBuf;

/// pcbnew-saved: expansion 0.05, minimum web 0.1, bridges allowed.
const SET: &str =
    include_str!("../../../copperpour-core/tests/fixtures/solder_mask_settings_kicad10.kicad_pcb");
/// pcbnew-saved: expansion 0, minimum web 0 (left out), bridges not allowed.
const ZERO: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/solder_mask_settings_zero_kicad10.kicad_pcb"
);

fn board_from(text: &str) -> (tempfile::TempDir, PathBuf) {
    copperpour_tool_api::test_support::temp_file("board.kicad_pcb", text)
}

/// The lines of `(setup …)` before `(tenting`, which follows the three values.
fn mask_lines(text: &str) -> String {
    let setup = text.find("(setup").unwrap();
    let start = text[..setup].rfind('\n').unwrap() + 1;
    let end = start + text[start..].find("(tenting").unwrap();
    text[start..end].to_string()
}

/// `text` indented with two spaces a level, as Copperpour's own writer does.
fn space_indented(text: &str) -> String {
    text.lines()
        .map(|line| {
            let tabs = line.len() - line.trim_start_matches('\t').len();
            format!("{}{}\n", "  ".repeat(tabs), &line[tabs..])
        })
        .collect()
}

/// SET with a stackup holding both mask colours, a footprint-level and a
/// pad-level mask margin, as KiCad 10 writes them.
fn with_overrides() -> String {
    let text = SET
        .replace(
            "\t(setup\n",
            "\t(setup\n\t\t(stackup\n\t\t\t(layer \"F.Mask\"\n\t\t\t\t(type \"Top Solder Mask\")\n\
             \t\t\t\t(color \"Green\")\n\t\t\t\t(thickness 0.01)\n\t\t\t)\n\
             \t\t\t(layer \"B.Mask\"\n\t\t\t\t(type \"Bottom Solder Mask\")\n\
             \t\t\t\t(color \"Black\")\n\t\t\t\t(thickness 0.01)\n\t\t\t)\n\
             \t\t\t(copper_finish \"None\")\n\t\t\t(dielectric_constraints no)\n\t\t)\n",
        )
        .replace(
            "\t\t(attr smd)\n",
            "\t\t(solder_mask_margin 0.02)\n\t\t(attr smd)\n",
        )
        .replacen(
            "\t\t\t(roundrect_rratio 0.25)\n",
            "\t\t\t(roundrect_rratio 0.25)\n\t\t\t(solder_mask_margin 0.01)\n",
            1,
        );
    assert_eq!(text.matches("solder_mask_margin").count(), 2);
    assert_eq!(text.matches("(color").count(), 2);
    text
}

/// A kicad-cli that fails, to show a call needs none.
fn failing_cli(dir: &Path) -> PathBuf {
    write_script(dir, "kicad-cli", "#!/bin/sh\nexit 3\n", "@exit /b 3\r\n")
}

fn body(result: &CallToolResult) -> Value {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
        }
        other => panic!("expected text content, got {other:?}"),
    }
}

fn ctx_with_cli(cli: &Path) -> ToolContext {
    let mut ctx = ctx_talking_to(String::new());
    ctx.config.kicad_cli = cli.display().to_string();
    ctx
}

async fn set(args: Value, ctx: &ToolContext) -> CallToolResult {
    handle_set(&args, ctx).await.unwrap()
}

/// Dry run, then apply with its revision.
async fn apply(mut args: Value, ctx: &ToolContext) -> (Value, CallToolResult) {
    let plan = body(&set(args.clone(), ctx).await);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    (plan, set(args, ctx).await)
}

fn to_zero(board: &Path) -> Value {
    json!({
        "board": board,
        "expansion_mm": 0,
        "min_web_width_mm": 0,
        "allow_bridges_in_footprints": false
    })
}

/// A kicad-cli that saves `replacement` over the copy it is asked to save.
fn cli_saving(dir: &Path, replacement: &Path) -> PathBuf {
    write_script(
        dir,
        "kicad-cli",
        &format!(
            "#!/bin/sh\ncp \"{}\" \"$4\" || exit 1\nexit 0\n",
            replacement.display()
        ),
        &format!(
            "@echo off\r\ncopy /y \"{}\" \"%~4\" >nul || exit /b 1\r\nexit /b 0\r\n",
            replacement.display()
        ),
    )
}

#[test]
fn the_values_are_read_as_pcbnew_set_them() {
    let set = read_settings(SET).unwrap();
    assert_eq!(set.expansion_nm, 50_000);
    assert_eq!(set.min_width_nm, 100_000);
    assert!(set.bridges);
    let zero = read_settings(ZERO).unwrap();
    assert_eq!(
        (zero.expansion_nm, zero.min_width_nm, zero.bridges),
        (0, 0, false)
    );
}

#[test]
fn the_edit_writes_the_values_as_kicad_does() {
    let zero = read_settings(ZERO).unwrap();
    let set = read_settings(SET).unwrap();
    assert_eq!(mask_lines(&edited(SET, zero).unwrap()), mask_lines(ZERO));
    assert_eq!(mask_lines(&edited(ZERO, set).unwrap()), mask_lines(SET));
    // Missing nodes go where KiCad puts them.
    let bare = ZERO
        .replace("\t\t(pad_to_mask_clearance 0)\n", "")
        .replace("\t\t(allow_soldermask_bridges_in_footprints no)\n", "");
    assert_ne!(bare, ZERO);
    assert_eq!(mask_lines(&edited(&bare, set).unwrap()), mask_lines(SET));
}

#[tokio::test]
async fn a_read_reports_the_saved_values_and_overrides() {
    let (_dir, board) = board_from(SET);
    let result = handle_get(&json!({"board": board}), &ctx_talking_to(String::new()))
        .await
        .unwrap();
    let answer = body(&result);
    assert_eq!(answer["solder_mask"]["expansion_mm"], 0.05);
    assert_eq!(answer["solder_mask"]["min_web_width_mm"], 0.1);
    assert_eq!(answer["solder_mask"]["allow_bridges_in_footprints"], true);
    assert_eq!(
        answer["overrides"],
        json!({
            "footprints_with_own_margin": 0,
            "footprints_with_own_margin_examples": [],
            "pads_with_own_margin": 0,
            "mask_colors": {},
        })
    );
    assert_eq!(answer["sources"]["solder_mask"], "saved_board", "{answer}");
    assert_eq!(
        answer["source_evidence"]["excludes_unsaved_editor_state"], true,
        "{answer}"
    );
}

#[tokio::test]
async fn a_read_counts_own_margins_and_names_the_mask_colours() {
    let (_dir, board) = board_from(&with_overrides());
    let result = handle_get(&json!({"board": board}), &ctx_talking_to(String::new()))
        .await
        .unwrap();
    let answer = body(&result);
    assert_eq!(
        answer["overrides"],
        json!({
            "footprints_with_own_margin": 1,
            "footprints_with_own_margin_examples": ["R1"],
            "pads_with_own_margin": 1,
            "mask_colors": {"F.Mask": "Green", "B.Mask": "Black"},
        })
    );
    // The margins are their own, not the board's.
    assert_eq!(answer["solder_mask"]["expansion_mm"], 0.05);
}

#[test]
fn nodes_a_board_leaves_out_read_as_kicads_defaults() {
    let bare = ZERO
        .replace("\t\t(pad_to_mask_clearance 0)\n", "")
        .replace("\t\t(allow_soldermask_bridges_in_footprints no)\n", "");
    let read = read_settings(&bare).unwrap();
    assert_eq!(
        (read.expansion_nm, read.min_width_nm, read.bridges),
        (0, 0, false)
    );
    let bridged = bare.replace(
        "\t(setup\n",
        "\t(setup\n\t\t(allow_soldermask_bridges_in_footprints yes)\n",
    );
    assert!(read_settings(&bridged).unwrap().bridges);
}

#[tokio::test]
async fn a_board_whose_values_do_not_read_is_refused_untouched() {
    for (text, why) in [
        (SET[..40].to_string(), "the board does not parse:"),
        (
            SET.replace(
                "(pad_to_mask_clearance 0.05)",
                "(pad_to_mask_clearance wide)",
            ),
            "(pad_to_mask_clearance …) does not hold a length",
        ),
        (
            SET.replace("(solder_mask_min_width 0.1)", "(solder_mask_min_width)"),
            "(solder_mask_min_width …) does not hold a length",
        ),
        (
            SET.replace(
                "(allow_soldermask_bridges_in_footprints yes)",
                "(allow_soldermask_bridges_in_footprints maybe)",
            ),
            "is neither yes nor no",
        ),
        (
            SET.replace("(capping no)", "(capping maybe)"),
            "(capping …) is neither yes nor no",
        ),
        (
            SET.replace("(filling no)", "(filling maybe)"),
            "(filling …) is neither yes nor no",
        ),
        (
            SET.replace("\t(setup\n", "\t(not_setup\n"),
            "the board has no (setup …) block",
        ),
        (
            SET.replace("\t(version 20260206)\n", "")
                .replace("\t(setup\n", "\t(not_setup\n"),
            "the board has no (setup …) block",
        ),
    ] {
        assert_ne!(text, SET);
        let (dir, board) = board_from(&text);
        let read = handle_get(&json!({"board": board}), &ctx_talking_to(String::new()))
            .await
            .unwrap();
        let read_body = body(&read);
        assert_eq!(
            extract_error_kind(&read).as_deref(),
            Some("malformed_file"),
            "{read_body}"
        );
        assert_eq!(read_body["error"]["path"], board.display().to_string());
        assert!(
            read_body["error"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains(why)),
            "{read_body}"
        );
        let ctx = ctx_with_cli(&noop_cli(dir.path()));
        let plan = set(to_zero(&board), &ctx).await;
        let plan_body = body(&plan);
        assert_eq!(
            extract_error_kind(&plan).as_deref(),
            Some("malformed_file"),
            "{plan_body}"
        );
        assert_eq!(plan_body["error"]["path"], board.display().to_string());
        assert!(
            plan_body["error"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains(why)),
            "{plan_body}"
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), text);
    }
}

#[tokio::test]
async fn nonstandard_setup_spacing_reads_and_blocks_in_place_edit() {
    let spaced = SET.replace("\t(setup\n", "\t( setup\n");
    assert_ne!(spaced, SET);
    let (dir, board) = board_from(&spaced);
    let read = handle_get(&json!({"board": board}), &ctx_talking_to(String::new()))
        .await
        .unwrap();
    assert!(!read.is_error, "{}", body(&read));
    assert_eq!(body(&read)["solder_mask"]["expansion_mm"], 0.05);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let plan = set(to_zero(&board), &ctx).await;
    let plan_body = body(&plan);
    assert_eq!(
        extract_error_kind(&plan).as_deref(),
        Some("plan_blocked"),
        "{plan_body}"
    );
    assert!(
        plan_body
            .to_string()
            .contains("not in standard '(setup' form"),
        "{plan_body}"
    );
    assert!(
        plan_body
            .to_string()
            .contains("kicad-cli pcb upgrade --force"),
        "{plan_body}"
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), spaced);
}

#[tokio::test]
async fn a_missing_or_malformed_board_returns_structured_errors_over_dispatch() {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .unwrap();

    let call = |name: &'static str, arguments: Value| {
        let handler = &handler;
        async move {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1099,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": arguments }
                }))
                .await
                .expect("tools/call receives a response");
            assert!(response.error.is_none(), "{response:?}");
            let result: CallToolResult =
                serde_json::from_value(response.result.expect("a result")).unwrap();
            assert!(result.is_error, "{}", body(&result));
            result
        }
    };

    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.kicad_pcb");
    for (tool, args) in [
        ("get_solder_mask_settings", json!({"board": missing})),
        ("set_solder_mask_settings", to_zero(&missing)),
    ] {
        let result = call(tool, args).await;
        let payload = body(&result);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("file_not_found"),
            "{tool}: {payload}"
        );
        assert_eq!(payload["error"]["path"], missing.display().to_string());
        assert_eq!(
            payload["error"]["absolute_path"],
            missing.display().to_string()
        );
    }

    let malformed_text = SET.replace("\t(setup\n", "\t(not_setup\n");
    let (_malformed_dir, malformed) = board_from(&malformed_text);
    for (tool, args) in [
        ("get_solder_mask_settings", json!({"board": malformed})),
        ("set_solder_mask_settings", to_zero(&malformed)),
    ] {
        let result = call(tool, args).await;
        let payload = body(&result);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("malformed_file"),
            "{tool}: {payload}"
        );
        assert_eq!(payload["error"]["path"], malformed.display().to_string());
        assert!(
            payload["error"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("the board has no (setup …) block")),
            "{tool}: {payload}"
        );
    }

    // Non-UTF-8 board bytes must return malformed_file on both tools, not handler_error.
    let bad_utf8_dir = tempfile::tempdir().unwrap();
    let bad_utf8 = bad_utf8_dir.path().join("bad_utf8.kicad_pcb");
    let raw_bytes = b"\xff\xfe(kicad_pcb)";
    std::fs::write(&bad_utf8, raw_bytes).unwrap();
    for (tool, args) in [
        ("get_solder_mask_settings", json!({"board": bad_utf8})),
        ("set_solder_mask_settings", to_zero(&bad_utf8)),
    ] {
        let result = call(tool, args).await;
        let payload = body(&result);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("malformed_file"),
            "{tool}: {payload}"
        );
        assert_eq!(payload["error"]["path"], bad_utf8.display().to_string());
        assert!(
            payload["error"]["reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty()),
            "{tool}: {payload}"
        );
        assert_eq!(std::fs::read(&bad_utf8).unwrap(), raw_bytes);
    }

    // Large truncated board with a long remaining token (unterminated quoted
    // string followed by 16 KiB) must report a non-zero offset and a bounded
    // excerpt ending in `…`, not echo the file.
    let large_truncated = format!("(kicad_pcb\n(setup \"{}", " ".repeat(16 * 1024));
    let (_large_dir, large_board) = board_from(&large_truncated);
    for (tool, args) in [
        ("get_solder_mask_settings", json!({"board": large_board})),
        ("set_solder_mask_settings", to_zero(&large_board)),
    ] {
        let result = call(tool, args).await;
        let payload = body(&result);
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("malformed_file"),
            "{tool}: {payload}"
        );
        let reason = payload["error"]["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("the board does not parse: Parse error at offset 18:"),
            "{reason}"
        );
        assert!(
            reason.ends_with("…\""),
            "truncated parse excerpt should end with ellipsis: {reason}"
        );
        assert!(
            reason.chars().count() <= 300,
            "parse error echoed too much input ({} chars): {reason}",
            reason.chars().count()
        );
        assert!(
            payload.to_string().len() < 1024,
            "response payload too large ({} bytes)",
            payload.to_string().len()
        );
    }
}

#[tokio::test]
async fn a_dry_run_plans_and_writes_nothing() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let plan = body(&set(to_zero(&board), &ctx).await);
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["changed"], true);
    assert_eq!(plan["source"], "file");
    assert_eq!(
        plan["before"],
        json!({"expansion_mm": 0.05, "min_web_width_mm": 0.1, "allow_bridges_in_footprints": true, "vias_filled_and_capped": false})
    );
    assert_eq!(
        plan["after"],
        json!({"expansion_mm": 0.0, "min_web_width_mm": 0.0, "allow_bridges_in_footprints": false, "vias_filled_and_capped": false})
    );
    assert!(
        plan["plan_revision"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[tokio::test]
async fn an_apply_writes_reads_back_and_keeps_the_rest() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let (_, applied) = apply(to_zero(&board), &ctx).await;
    assert!(!applied.is_error, "{}", body(&applied));
    let answer = body(&applied);
    assert_eq!(answer["readback_verified"], true);
    assert_eq!(answer["warning"], FILE_ONLY_EDIT_WARNING);
    let written = std::fs::read_to_string(&board).unwrap();
    assert_eq!(mask_lines(&written), mask_lines(ZERO));
    let rest = |text: &str| text.replace(&mask_lines(text), "");
    assert_eq!(rest(&written), rest(SET));
}

#[tokio::test]
async fn a_value_left_out_is_kept() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let (_, applied) = apply(json!({"board": board, "expansion_mm": 0}), &ctx).await;
    assert!(!applied.is_error, "{}", body(&applied));
    let read = read_settings(&std::fs::read_to_string(&board).unwrap()).unwrap();
    assert_eq!(
        (read.expansion_nm, read.min_width_nm, read.bridges),
        (0, 100_000, true)
    );
}

#[tokio::test]
async fn a_stale_revision_writes_nothing() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let plan = body(&set(to_zero(&board), &ctx).await);
    let touched = SET.replace("(at 10 5)", "(at 10 6)");
    assert_ne!(touched, SET);
    std::fs::write(&board, &touched).unwrap();
    let mut args = to_zero(&board);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = set(args, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), touched);
}

#[tokio::test]
async fn an_apply_needs_the_dry_runs_revision() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let mut args = to_zero(&board);
    args["dry_run"] = json!(false);
    let result = set(args, &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[tokio::test]
async fn a_request_with_no_value_or_a_value_out_of_range_is_refused() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let none = set(json!({"board": board}), &ctx).await;
    assert_eq!(
        extract_error_kind(&none).as_deref(),
        Some("invalid_argument")
    );
    let wide = set(json!({"board": board, "expansion_mm": 1.5}), &ctx).await;
    assert_eq!(
        extract_error_kind(&wide).as_deref(),
        Some("invalid_argument")
    );
    let negative = set(json!({"board": board, "min_web_width_mm": -0.1}), &ctx).await;
    assert_eq!(
        extract_error_kind(&negative).as_deref(),
        Some("invalid_argument")
    );
    for refused in [
        json!({"expansion_mm": -1.001}),
        json!({"min_web_width_mm": 10.001}),
        json!({"expansion_mm": "0.05"}),
        json!({"allow_bridges_in_footprints": "yes"}),
        json!({"expansion_mm": 0, "expected_plan_revision": 7}),
    ] {
        let mut args = refused.clone();
        args["board"] = json!(board);
        let result = set(args, &ctx).await;
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("invalid_argument"),
            "{refused}"
        );
    }
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[tokio::test]
async fn the_ranges_ends_are_accepted_and_planned_exactly() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    for (expansion, width) in [(-1.0, 0.0), (1.0, 10.0), (-0.0254, 0.127)] {
        let plan = body(
            &set(
                json!({"board": board, "expansion_mm": expansion, "min_web_width_mm": width}),
                &ctx,
            )
            .await,
        );
        assert_eq!(
            plan["after"],
            json!({"expansion_mm": expansion, "min_web_width_mm": width, "allow_bridges_in_footprints": true, "vias_filled_and_capped": false}),
            "{plan}"
        );
    }
    // Lengths are KiCad's nanometres, written as KiCad writes them.
    let target = MaskSettings {
        expansion_nm: -25_400,
        min_width_nm: 127_000,
        bridges: false,
        capping: false,
        filling: false,
    };
    let written = edited(ZERO, target).unwrap();
    assert!(mask_lines(&written).contains("(pad_to_mask_clearance -0.0254)\n\t\t(solder_mask_min_width 0.127)\n\t\t(allow_soldermask_bridges_in_footprints no)"), "{}", mask_lines(&written));
}

#[tokio::test]
async fn a_revision_for_other_values_or_another_board_is_stale() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    // The same board, other values.
    let plan = body(&set(json!({"board": board, "expansion_mm": 0}), &ctx).await);
    let other = json!({
        "board": board,
        "expansion_mm": 0.1,
        "dry_run": false,
        "expected_plan_revision": plan["plan_revision"],
    });
    let result = set(other, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    // The same values, a copy of the board elsewhere.
    let (_twin_dir, twin) = board_from(SET);
    let elsewhere = json!({
        "board": twin,
        "expansion_mm": 0,
        "dry_run": false,
        "expected_plan_revision": plan["plan_revision"],
    });
    let result = set(elsewhere, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
    assert_eq!(std::fs::read_to_string(&twin).unwrap(), SET);
}

#[tokio::test]
async fn an_apply_that_changes_nothing_writes_nothing() {
    let (dir, board) = board_from(SET);
    // kicad-cli is not needed when nothing changes.
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let (plan, applied) = apply(
        json!({"board": board, "expansion_mm": 0.05, "allow_bridges_in_footprints": true}),
        &ctx,
    )
    .await;
    assert_eq!(plan["changed"], false);
    assert!(!applied.is_error, "{}", body(&applied));
    let answer = body(&applied);
    assert_eq!(answer["changed"], false);
    assert_eq!(answer["readback_verified"], true);
    assert!(answer.get("warning").is_none(), "{answer}");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[tokio::test]
async fn a_stale_revision_on_an_unchanged_apply_is_refused() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let unchanged_args =
        json!({"board": board, "expansion_mm": 0.05, "allow_bridges_in_footprints": true});
    let plan = body(&set(unchanged_args.clone(), &ctx).await);
    assert_eq!(plan["changed"], false);
    let touched = SET.replace("(at 10 5)", "(at 10 6)");
    assert_ne!(touched, SET);
    std::fs::write(&board, &touched).unwrap();
    let mut args = unchanged_args;
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = set(args, &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("stale_target"),
        "{}",
        body(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), touched);
}

#[tokio::test]
async fn a_board_saved_after_the_read_is_left_as_saved() {
    use crate::tools::write_hook;
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let plan = body(&set(to_zero(&board), &ctx).await);
    let saved = SET.replace("(at 10 5)", "(at 10 6)");
    assert_ne!(saved, SET);
    write_hook::set(saved.clone());
    let mut args = to_zero(&board);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = set(args, &ctx).await;
    assert!(!write_hook::armed());
    assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), saved);
}

/// The second check: KiCad may open the board while kicad-cli loads the copy.
#[tokio::test]
async fn a_board_kicad_opens_during_the_probe_is_refused_untouched() {
    let (dir, board) = board_from(SET);
    let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).unwrap();
    let cli = write_script(
        dir.path(),
        "kicad-cli",
        &format!("#!/bin/sh\ntouch \"{}\"\nexit 0\n", lock.display()),
        &format!(
            "@echo off\r\ntype nul > \"{}\"\r\nexit /b 0\r\n",
            lock.display()
        ),
    );
    let (plan, result) = apply(to_zero(&board), &ctx_with_cli(&cli)).await;
    assert_eq!(plan["dry_run"], true, "{plan}");
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback"),
        "{}",
        body(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[tokio::test]
async fn a_board_older_than_the_bridges_flag_is_not_written() {
    for (version, refused) in [("20211014", true), ("20220814", true), ("20220815", false)] {
        let text = SET.replace("(version 20260206)", &format!("(version {version})"));
        assert_ne!(text, SET);
        let (dir, board) = board_from(&text);
        let ctx = ctx_with_cli(&noop_cli(dir.path()));
        let (plan, applied) = apply(to_zero(&board), &ctx).await;
        if refused {
            assert_eq!(plan["error"]["kind"], "plan_blocked", "{plan}");
            assert!(
                plan.to_string().contains(&format!("version {version}")),
                "{plan}"
            );
            // The refused plan has no revision; an apply with one is refused
            // before the revision is compared.
            assert!(plan.get("plan_revision").is_none(), "{plan}");
            let mut args = to_zero(&board);
            args["dry_run"] = json!(false);
            args["expected_plan_revision"] = json!("sha256:0");
            let forced = set(args, &ctx).await;
            assert_eq!(extract_error_kind(&forced).as_deref(), Some("plan_blocked"));
            drop(applied);
            assert_eq!(std::fs::read_to_string(&board).unwrap(), text);
        } else {
            assert!(!applied.is_error, "{}", body(&applied));
        }
    }
    let unversioned = SET.replace("\t(version 20260206)\n", "");
    assert!(
        older_than(&unversioned, BRIDGES_FLAG_VERSION, BRIDGES)
            .unwrap()
            .contains("version none")
    );
}

#[tokio::test]
async fn missing_nodes_go_after_the_stackup() {
    let text = with_overrides()
        .replace("\t\t(pad_to_mask_clearance 0.05)\n", "")
        .replace("\t\t(solder_mask_min_width 0.1)\n", "")
        .replace("\t\t(allow_soldermask_bridges_in_footprints yes)\n", "");
    let target = MaskSettings {
        expansion_nm: 50_000,
        min_width_nm: 100_000,
        bridges: true,
        capping: false,
        filling: false,
    };
    assert_eq!(edited(&text, target).unwrap(), with_overrides());
}

#[tokio::test]
async fn a_crlf_or_space_indented_board_keeps_its_form() {
    for (from, to) in [
        (SET.replace('\n', "\r\n"), ZERO.replace('\n', "\r\n")),
        (ZERO.replace('\n', "\r\n"), SET.replace('\n', "\r\n")),
        (space_indented(SET), space_indented(ZERO)),
        (space_indented(ZERO), space_indented(SET)),
    ] {
        let target = read_settings(&to).unwrap();
        let (dir, board) = board_from(&from);
        let ctx = ctx_with_cli(&noop_cli(dir.path()));
        let mut args = json!({
            "board": board,
            "expansion_mm": target.expansion_nm as f64 / 1e6,
            "min_web_width_mm": target.min_width_nm as f64 / 1e6,
            "allow_bridges_in_footprints": target.bridges,
        });
        args["board"] = json!(board);
        let (_, applied) = apply(args, &ctx).await;
        assert!(!applied.is_error, "{}", body(&applied));
        let written = std::fs::read_to_string(&board).unwrap();
        assert_eq!(mask_lines(&written), mask_lines(&to));
        if from.contains("\r\n") {
            assert!(!written.replace("\r\n", "").contains('\n'));
        }
    }
}

#[tokio::test]
async fn kicad_reading_the_values_otherwise_blocks_the_write() {
    let (dir, board) = board_from(SET);
    // KiCad "saves" the copy with the old values.
    let unchanged = dir.path().join("unchanged.kicad_pcb");
    std::fs::write(&unchanged, SET).unwrap();
    let ctx = ctx_with_cli(&cli_saving(dir.path(), &unchanged));
    let (_, result) = apply(to_zero(&board), &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert!(body(&result).to_string().contains("KiCad reads"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[tokio::test]
async fn without_a_working_kicad_cli_nothing_is_written() {
    let (dir, board) = board_from(SET);
    let (_, result) = apply(to_zero(&board), &ctx_with_cli(&failing_cli(dir.path()))).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[tokio::test]
async fn a_board_held_open_in_kicad_is_refused() {
    let (dir, board) = board_from(SET);
    let server = spawn_kicad_holding_board(&board.canonicalize().unwrap(), |_| None);
    let mut ctx = ctx_talking_to(server.address().to_string());
    ctx.config.kicad_cli = noop_cli(dir.path()).display().to_string();
    let result = set(to_zero(&board), &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

#[test]
fn a_misspelt_argument_is_refused_by_the_served_schema() {
    let tool = set_tool();
    assert!(
        tool.input_validator
            .is_valid(&json!({"board": "b.kicad_pcb", "expansion_mm": 0}))
    );
    assert!(
        !tool
            .input_validator
            .is_valid(&json!({"board": "b.kicad_pcb", "expansion": 0}))
    );
    assert!(
        tool.input_validator
            .is_valid(&json!({"board": "b.kicad_pcb", "mask_to_copper_clearance_mm": 25}))
    );
    for refused in [
        json!({"board": "b.kicad_pcb", "mask_to_copper_clearance": 0}),
        json!({"board": "b.kicad_pcb", "mask_to_copper_clearance_mm": 25.001}),
    ] {
        assert!(!tool.input_validator.is_valid(&refused), "{refused}");
    }
}

/// Live, against a real kicad-cli: KiCad's own load and save of the written
/// board keeps the three values and writes them as they were written,
/// including where the nodes were missing and the board has a stackup.
///
///     KICAD_CLI=… cargo test -p copperpour-tools-pcb --lib board_mask_settings -- --ignored
#[tokio::test]
#[ignore = "needs a real kicad-cli"]
async fn live_kicad_keeps_the_written_values() {
    let cli = PathBuf::from(std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into()));
    // The stackup and margin board is in KiCad's own form: it saves it unchanged.
    let overrides = with_overrides();
    let (_dir, board) = board_from(&overrides);
    crate::tools::cli::resave_board(&cli.display().to_string(), &board)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&board).unwrap(), overrides);
    let bare_overrides = overrides
        .replace("\t\t(pad_to_mask_clearance 0.05)\n", "")
        .replace("\t\t(solder_mask_min_width 0.1)\n", "")
        .replace("\t\t(allow_soldermask_bridges_in_footprints yes)\n", "");
    for (text, args) in [
        (
            SET,
            json!({"expansion_mm": 0, "min_web_width_mm": 0, "allow_bridges_in_footprints": false}),
        ),
        (
            ZERO,
            json!({"expansion_mm": -0.025, "min_web_width_mm": 0.127, "allow_bridges_in_footprints": true}),
        ),
        (
            &bare_overrides,
            json!({"expansion_mm": 0.0254, "min_web_width_mm": 0.05, "allow_bridges_in_footprints": false}),
        ),
    ] {
        let (_dir, board) = board_from(text);
        let mut args = args;
        args["board"] = json!(board);
        let (_, applied) = apply(args, &ctx_with_cli(&cli)).await;
        assert!(!applied.is_error, "{}", body(&applied));
        let ours = std::fs::read_to_string(&board).unwrap();
        crate::tools::cli::resave_board(&cli.display().to_string(), &board)
            .await
            .unwrap();
        let kicads = std::fs::read_to_string(&board).unwrap();
        assert_eq!(mask_lines(&kicads), mask_lines(&ours));
    }
}

// ─── Mask to copper clearance, in the project file ────────────────────────────

/// A project KiCad 10.0.8 saved with the clearance at 0.2 mm.
const PROJECT: &str =
    include_str!("../../../copperpour-core/tests/fixtures/solder_mask_to_copper_kicad10.kicad_pro");

/// [`PROJECT`] with another value for the clearance, in JSON.
fn project_with(clearance: &str) -> String {
    let key = "\"solder_mask_to_copper_clearance\": ";
    let edited = PROJECT.replace(&format!("{key}0.2"), &format!("{key}{clearance}"));
    assert_ne!(edited, PROJECT);
    edited
}

fn project_beside(board: &Path, text: &str) -> PathBuf {
    let project = board.with_extension("kicad_pro");
    std::fs::write(&project, text).unwrap();
    project
}

async fn get(board: &Path) -> CallToolResult {
    handle_get(&json!({"board": board}), &ctx_talking_to(String::new()))
        .await
        .unwrap()
}

fn to_clearance(board: &Path, mm: f64) -> Value {
    json!({"board": board, "mask_to_copper_clearance_mm": mm})
}

/// KiCad writes neither `{}`, which stands for a KiCad 6 project without the key,
/// nor a value outside its range; it reads each as 0.
#[tokio::test]
async fn a_read_reports_the_projects_mask_to_copper_clearance() {
    let (_dir, board) = board_from(SET);
    let bare = get(&board).await;
    assert_eq!(body(&bare)["solder_mask"][MASK_TO_COPPER], 0.0);
    for (text, mm) in [
        (PROJECT.to_string(), 0.2),
        ("{}".to_string(), 0.0),
        (project_with("25.001"), 0.0),
        (project_with("-0.001"), 0.0),
        (project_with("25.0"), 25.0),
    ] {
        project_beside(&board, &text);
        let answer = body(&get(&board).await);
        assert_eq!(answer["solder_mask"][MASK_TO_COPPER], mm, "{text}");
        assert_eq!(answer["sources"][MASK_TO_COPPER], "project_file");
    }
}

#[tokio::test]
async fn a_read_names_a_project_lock_in_its_evidence() {
    let (_dir, board) = board_from(SET);
    project_beside(&board, PROJECT);
    std::fs::write(board.with_file_name("~board.kicad_pro.lck"), "{}").unwrap();
    let answer = body(&get(&board).await);
    assert_eq!(
        answer["source_evidence"]["reason"], "saved_snapshot_only_with_editor_lock",
        "{answer}"
    );
}

#[tokio::test]
async fn a_clearance_apply_writes_the_project_alone_and_keeps_the_rest() {
    let (dir, board) = board_from(SET);
    let project = project_beside(&board, PROJECT);
    // kicad-cli cannot see the value, so none is asked.
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let (plan, applied) = apply(to_clearance(&board, 0.0), &ctx).await;
    assert_eq!(plan["before"], json!({"mask_to_copper_clearance_mm": 0.2}));
    assert_eq!(plan["after"], json!({"mask_to_copper_clearance_mm": 0.0}));
    assert_eq!(plan["changed"], true);
    assert!(!applied.is_error, "{}", body(&applied));
    assert_eq!(body(&applied)["readback_verified"], true);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
    let mut expected: Value = serde_json::from_str(PROJECT).unwrap();
    expected["board"]["design_settings"]["rules"]["solder_mask_to_copper_clearance"] = json!(0.0);
    assert_eq!(written, expected);
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}

/// KiCad never writes `{}`; it stands for a KiCad 6 project without the key,
/// beside a board in KiCad 6's format, which this value has no need to refuse.
#[tokio::test]
async fn a_project_without_the_key_gets_it() {
    let (dir, board) = board_from(&SET.replace("(version 20260206)", "(version 20211014)"));
    let project = project_beside(&board, "{}");
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let (_, applied) = apply(to_clearance(&board, 0.05), &ctx).await;
    assert!(!applied.is_error, "{}", body(&applied));
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
    assert_eq!(
        written,
        json!({"board": {"design_settings": {"rules": {"solder_mask_to_copper_clearance": 0.05}}}})
    );
}

#[tokio::test]
async fn a_clearance_that_already_holds_writes_nothing() {
    let (dir, board) = board_from(SET);
    // Not as Copperpour writes JSON, so a rewrite would show.
    let compact = serde_json::from_str::<Value>(PROJECT).unwrap().to_string();
    let project = project_beside(&board, &compact);
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let (plan, applied) = apply(to_clearance(&board, 0.2), &ctx).await;
    assert_eq!(plan["changed"], false, "{plan}");
    assert!(!applied.is_error, "{}", body(&applied));
    assert_eq!(std::fs::read_to_string(&project).unwrap(), compact);
}

#[tokio::test]
async fn a_clearance_plan_refuses_a_project_kicad_holds() {
    let (dir, board) = board_from(SET);
    let project = project_beside(&board, PROJECT);
    std::fs::write(board.with_file_name("~board.kicad_pro.lck"), "{}").unwrap();
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    // Also for the value the file holds, as KiCad may hold another.
    for mm in [0.0, 0.2] {
        let plan = set(to_clearance(&board, mm), &ctx).await;
        assert_eq!(
            extract_error_kind(&plan).as_deref(),
            Some("unsafe_file_fallback"),
            "{}",
            body(&plan)
        );
    }
    assert_eq!(std::fs::read_to_string(&project).unwrap(), PROJECT);
}

#[tokio::test]
async fn a_clearance_dry_run_with_a_current_revision_writes_nothing() {
    let (dir, board) = board_from(SET);
    let project = project_beside(&board, PROJECT);
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let mut args = to_clearance(&board, 0.0);
    let plan = body(&set(args.clone(), &ctx).await);
    args["dry_run"] = json!(true);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    assert_eq!(body(&set(args, &ctx).await), plan);
    assert_eq!(std::fs::read_to_string(&project).unwrap(), PROJECT);
}

#[tokio::test]
async fn a_clearance_beside_a_board_value_is_refused() {
    let (dir, board) = board_from(SET);
    let project = project_beside(&board, PROJECT);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    for (field, value) in [
        ("expansion_mm", json!(0)),
        ("min_web_width_mm", json!(0)),
        ("allow_bridges_in_footprints", json!(false)),
        ("vias_filled_and_capped", json!(true)),
    ] {
        let mut args = to_clearance(&board, 0.0);
        args[field] = value;
        let result = set(args, &ctx).await;
        let payload = body(&result);
        assert_eq!(payload["error"]["kind"], "invalid_argument", "{payload}");
        assert_eq!(payload["error"]["field"], MASK_TO_COPPER, "{payload}");
    }
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
    assert_eq!(std::fs::read_to_string(&project).unwrap(), PROJECT);
}

#[tokio::test]
async fn the_clearance_range_is_kicads() {
    let (dir, board) = board_from(SET);
    project_beside(&board, PROJECT);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    for mm in [0.0, 25.0] {
        let plan = body(&set(to_clearance(&board, mm), &ctx).await);
        assert_eq!(plan["after"][MASK_TO_COPPER], mm, "{plan}");
    }
    for mm in [-0.001, 25.001] {
        let result = set(to_clearance(&board, mm), &ctx).await;
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("invalid_argument"),
            "{mm}"
        );
    }
}

/// The broken projects are ones KiCad never writes.
#[tokio::test]
async fn a_project_that_does_not_read_is_refused_untouched() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let missing = set(to_clearance(&board, 0.1), &ctx).await;
    assert_eq!(
        extract_error_kind(&missing).as_deref(),
        Some("file_not_found"),
        "{}",
        body(&missing)
    );
    assert!(!board.with_extension("kicad_pro").exists());
    let nowhere = dir.path().join("missing.kicad_pcb");
    project_beside(&nowhere, PROJECT);
    let result = set(to_clearance(&nowhere, 0.1), &ctx).await;
    let payload = body(&result);
    assert_eq!(payload["error"]["kind"], "file_not_found", "{payload}");
    assert_eq!(payload["error"]["path"], nowhere.display().to_string());
    for (text, why) in [
        ("{", "the project does not parse:"),
        ("[]", "the project is not an object"),
        (r#"{"board": null}"#, "board is not an object"),
        (
            r#"{"board": {"design_settings": {"rules": 1}}}"#,
            "board.design_settings.rules is not an object",
        ),
        (
            r#"{"board": {"design_settings": {"rules": {"solder_mask_to_copper_clearance": "0"}}}}"#,
            "rules.solder_mask_to_copper_clearance is not a number",
        ),
    ] {
        let project = project_beside(&board, text);
        for result in [
            get(&board).await,
            set(to_clearance(&board, 0.1), &ctx).await,
        ] {
            let payload = body(&result);
            assert_eq!(payload["error"]["kind"], "malformed_file", "{payload}");
            assert_eq!(payload["error"]["path"], project.display().to_string());
            assert!(
                payload["error"]["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains(why)),
                "{payload}"
            );
        }
        assert_eq!(std::fs::read_to_string(&project).unwrap(), text);
    }
}

#[tokio::test]
async fn a_clearance_plan_for_an_edited_project_or_another_value_is_stale() {
    let (dir, board) = board_from(SET);
    let project = project_beside(&board, PROJECT);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let plan = body(&set(to_clearance(&board, 0.0), &ctx).await);
    let mut args = to_clearance(&board, 0.1);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let other_value = set(args.clone(), &ctx).await;
    assert_eq!(
        extract_error_kind(&other_value).as_deref(),
        Some("stale_target")
    );
    let edited = PROJECT.replace("\"min_track_width\": 0.2", "\"min_track_width\": 0.25");
    assert_ne!(edited, PROJECT);
    project_beside(&board, &edited);
    args["mask_to_copper_clearance_mm"] = json!(0.0);
    let result = set(args, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    let message = body(&result)["message"].to_string();
    assert!(
        message.contains("the project or the request changed"),
        "{message}"
    );
    assert_eq!(std::fs::read_to_string(&project).unwrap(), edited);
}

#[tokio::test]
async fn a_clearance_is_not_set_in_a_board_held_open_in_kicad() {
    let (dir, board) = board_from(SET);
    let project = project_beside(&board, PROJECT);
    let server = spawn_kicad_holding_board(&board.canonicalize().unwrap(), |_| None);
    let mut ctx = ctx_talking_to(server.address().to_string());
    ctx.config.kicad_cli = noop_cli(dir.path()).display().to_string();
    let result = set(to_clearance(&board, 0.0), &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
    assert_eq!(std::fs::read_to_string(&project).unwrap(), PROJECT);
}

#[test]
fn a_board_that_reads_back_otherwise_is_reported() {
    let zero = read_settings(ZERO).unwrap();
    assert_eq!(written_mismatch(ZERO, zero), None);
    assert!(written_mismatch(SET, zero).unwrap().contains("reads back"));
    assert!(written_mismatch("(kicad_pcb)", zero).is_some());
}

/// Live, against a real kicad-cli: its DRC reads the clearance from the key
/// this tool writes.
///
///     KICAD_CLI=… cargo test -p copperpour-tools-pcb --lib board_mask_settings -- --ignored
#[tokio::test]
#[ignore = "needs a real kicad-cli"]
async fn live_drc_follows_the_written_clearance() {
    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour-core/tests/fixtures");
    let dir = tempfile::tempdir().unwrap();
    for extension in ["kicad_pcb", "kicad_pro"] {
        std::fs::copy(
            fixtures.join(format!("solder_mask_to_copper_kicad10.{extension}")),
            dir.path().join(format!("board.{extension}")),
        )
        .unwrap();
    }
    let board = dir.path().join("board.kicad_pcb");
    assert_eq!(body(&get(&board).await)["solder_mask"][MASK_TO_COPPER], 0.2);
    let ctx = ctx_with_cli(Path::new(&cli));
    for (set_to, bridged) in [(None, true), (Some(0.0), false), (Some(0.2), true)] {
        if let Some(mm) = set_to {
            let (_, applied) = apply(to_clearance(&board, mm), &ctx).await;
            assert!(!applied.is_error, "{}", body(&applied));
        }
        let report = crate::tools::cli::run_drc(&cli, &board, false)
            .await
            .unwrap();
        assert_eq!(
            report
                .violations
                .iter()
                .any(|violation| violation.rule == "solder_mask_bridge"),
            bridged,
            "{set_to:?}"
        );
    }
}

// ─── Vias filled and capped ───────────────────────────────────────────────────

/// SET, where KiCad wrote `(capping no)` and `(filling no)`, with these instead.
fn with_vias(capping: &str, filling: &str) -> String {
    let text = SET
        .replace("(capping no)", &format!("(capping {capping})"))
        .replace("(filling no)", &format!("(filling {filling})"));
    assert!(text.contains(&format!("(capping {capping})")));
    assert!(text.contains(&format!("(filling {filling})")));
    text
}

fn without_via_nodes() -> String {
    let text = SET
        .replace("\t\t(capping no)\n", "")
        .replace("\t\t(filling no)\n", "");
    assert!(!text.contains("(capping") && !text.contains("(filling"));
    text
}

#[tokio::test]
async fn a_read_reports_vias_filled_and_capped_only_if_both_are() {
    for (text, both, apart) in [
        (with_vias("yes", "yes"), true, None),
        (with_vias("no", "no"), false, None),
        (with_vias("yes", "no"), false, Some((true, false))),
        (with_vias("no", "yes"), false, Some((false, true))),
        (without_via_nodes(), false, None),
    ] {
        let (_dir, board) = board_from(&text);
        let result = handle_get(&json!({"board": board}), &ctx_talking_to(String::new()))
            .await
            .unwrap();
        let values = body(&result)["solder_mask"].clone();
        assert_eq!(values["vias_filled_and_capped"], both, "{values}");
        assert_eq!(
            values.get("via_capping"),
            apart.map(|a| json!(a.0)).as_ref(),
            "{values}"
        );
        assert_eq!(
            values.get("via_filling"),
            apart.map(|a| json!(a.1)).as_ref(),
            "{values}"
        );
    }
}

#[tokio::test]
async fn setting_vias_filled_and_capped_changes_those_two_lines_alone() {
    let yes = with_vias("yes", "yes");
    for (from, value, to) in [
        (SET.to_string(), true, yes.clone()),
        (yes.clone(), false, SET.to_string()),
        (with_vias("yes", "no"), true, yes.clone()),
        (with_vias("no", "yes"), true, yes.clone()),
        // Missing nodes go where KiCad puts them.
        (without_via_nodes(), true, yes.clone()),
    ] {
        let (dir, board) = board_from(&from);
        let ctx = ctx_with_cli(&noop_cli(dir.path()));
        let args = json!({"board": board, "vias_filled_and_capped": value});
        let plan = body(&set(args.clone(), &ctx).await);
        assert_eq!(plan["changed"], true, "{plan}");
        assert_eq!(plan["after"]["vias_filled_and_capped"], value, "{plan}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), from);
        let (_, applied) = apply(args, &ctx).await;
        assert!(!applied.is_error, "{}", body(&applied));
        assert_eq!(body(&applied)["readback_verified"], true);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), to);
    }
}

#[tokio::test]
async fn vias_left_out_are_kept_as_the_board_has_them() {
    for text in [
        with_vias("yes", "no"),
        with_vias("yes", "yes"),
        without_via_nodes(),
    ] {
        let (dir, board) = board_from(&text);
        let ctx = ctx_with_cli(&noop_cli(dir.path()));
        let (_, applied) = apply(json!({"board": board, "expansion_mm": 0}), &ctx).await;
        assert!(!applied.is_error, "{}", body(&applied));
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            text.replace("(pad_to_mask_clearance 0.05)", "(pad_to_mask_clearance 0)")
        );
    }
}

#[tokio::test]
async fn a_board_older_than_the_via_protection_nodes_does_not_get_them() {
    for (version, refused) in [("20241229", true), ("20250227", true), ("20250228", false)] {
        let text =
            without_via_nodes().replace("(version 20260206)", &format!("(version {version})"));
        assert!(text.contains(&format!("(version {version})")));
        for value in [true, false] {
            let (dir, board) = board_from(&text);
            let ctx = ctx_with_cli(&noop_cli(dir.path()));
            let args = json!({"board": board, "vias_filled_and_capped": value});
            let plan = body(&set(args, &ctx).await);
            if refused {
                assert_eq!(plan["error"]["kind"], "plan_blocked", "{plan}");
                let said = plan.to_string();
                assert!(said.contains(&format!("version {version}")), "{plan}");
                assert!(said.contains("20250228, the first with (capping"), "{plan}");
            } else {
                assert_eq!(plan["changed"], value, "{plan}");
            }
            assert_eq!(std::fs::read_to_string(&board).unwrap(), text);
        }
        // The other values are still written.
        let (dir, board) = board_from(&text);
        let ctx = ctx_with_cli(&noop_cli(dir.path()));
        let (_, applied) = apply(json!({"board": board, "expansion_mm": 0}), &ctx).await;
        assert!(!applied.is_error, "{}", body(&applied));
        let written = std::fs::read_to_string(&board).unwrap();
        assert!(!written.contains("(capping") && !written.contains("(filling"));
    }
}

#[tokio::test]
async fn a_plan_does_not_apply_another_value_for_the_vias() {
    let (dir, board) = board_from(SET);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let mut args = json!({"board": board, "vias_filled_and_capped": true});
    let plan = body(&set(args.clone(), &ctx).await);
    args["vias_filled_and_capped"] = json!(false);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = set(args, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SET);
}
