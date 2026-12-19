use super::*;
use crate::mcp::error::extract_error_kind;
use crate::tools::cli::test_support::{noop_cli, write_script};
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use crate::tools::pcb_board::layers::{handle_set_board_layer_name, layer_name_mismatch};
use std::path::PathBuf;

/// KiCad 10.0.8's resave of a board after `add_layer` calls: eight inner
/// copper layers, `Eco1.User`, which KiCad names `User.Eco1`, `User.1`, and
/// `User.2` typed `front`.
const SOURCE: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/add_layer_kicad10.kicad_pcb");
/// KiCad 10.0.8's resave of SOURCE after the calls of
/// `set_board_layer_name_writes_the_names_kicad_writes`.
const NAMED: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/layer_user_name_kicad10.kicad_pcb");

fn board_from(text: &str) -> (tempfile::TempDir, PathBuf) {
    copperpour_tool_api::test_support::temp_file("board.kicad_pcb", text)
}

fn ctx_with_cli(cli: &Path) -> ToolContext {
    let mut ctx = ctx_talking_to(String::new());
    ctx.config.kicad_cli = cli.display().to_string();
    ctx
}

/// A kicad-cli that fails, to show a call needs none.
fn failing_cli(dir: &Path) -> PathBuf {
    write_script(dir, "kicad-cli", "#!/bin/sh\nexit 3\n", "@exit /b 3\r\n")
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

fn body(result: &CallToolResult) -> serde_json::Value {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
        }
        other => panic!("expected text content, got {other:?}"),
    }
}

async fn set_name(board: &Path, layer: &str, user_name: &str, ctx: &ToolContext) -> CallToolResult {
    let args = json!({"board": board, "layer": layer, "user_name": user_name});
    handle_set_board_layer_name(&args, ctx).await.unwrap()
}

/// The calls go through the served dispatch, and the board they leave is the
/// one KiCad 10.0.8 saves from it, byte for byte.
#[tokio::test]
async fn set_board_layer_name_writes_the_names_kicad_writes() {
    let (dir, board) = board_from(SOURCE);
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        kicad_cli: noop_cli(dir.path()).display().to_string(),
        ..Default::default()
    })
    .await
    .unwrap();
    for (layer, user_name, written, previous) in [
        ("User.1", "Fab Drawing", json!("Fab Drawing"), json!(null)),
        ("In1.Cu", "GND", json!("GND"), json!(null)),
        ("Eco1.User", "Notes", json!("Notes"), json!("User.Eco1")),
        ("User.2", "Assembly Top", json!("Assembly Top"), json!(null)),
        ("F.Cu", "Top", json!("Top"), json!(null)),
        // A layer's own name is no user name.
        ("F.Cu", "F.Cu", json!(null), json!("Top")),
    ] {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 907,
                "method": "tools/call",
                "params": {
                    "name": "set_board_layer_name",
                    "arguments": {"board": board, "layer": layer, "user_name": user_name}
                }
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert_ne!(result["isError"], json!(true), "{result}");
        let answer: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(answer["layer"], layer, "{answer}");
        assert_eq!(answer["user_name"], written, "{answer}");
        assert_eq!(answer["previous_user_name"], previous, "{answer}");
        assert_eq!(answer["changed"], true, "{answer}");
        assert_eq!(answer["readback_verified"], true, "{answer}");
    }
    assert_eq!(std::fs::read_to_string(&board).unwrap(), NAMED);
}

#[tokio::test]
async fn a_layer_the_board_lacks_is_refused_untouched() {
    let (dir, board) = board_from(SOURCE);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    let result = set_name(&board, "User.3", "Notes", &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(
        body(&result)["error"]["field"],
        "layer",
        "{}",
        body(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

/// Board Setup's "Layer name '%s' already in use.": a layer shows its user
/// name, or else its own. The no-op kicad-cli leaves the copy as written,
/// which for SOURCE, KiCad's own save, is the copy KiCad saves.
#[tokio::test]
async fn a_name_another_layer_shows_is_refused_untouched() {
    let (dir, board) = board_from(SOURCE);
    let ctx = ctx_with_cli(&noop_cli(dir.path()));
    for (user_name, other) in [("User.2", "User.2"), ("User.Eco1", "Eco1.User")] {
        let result = set_name(&board, "User.1", user_name, &ctx).await;
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        let answer = body(&result);
        assert_eq!(answer["error"]["field"], "user_name", "{answer}");
        assert!(
            answer
                .to_string()
                .contains(&format!("already in use by {other}")),
            "{answer}"
        );
    }
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

/// The names layers show are read off KiCad's save, not the board as read.
/// The board has Eco1.User as add_layer writes it, `(21 "Eco1.User" user)`,
/// with no user name; the kicad-cli saves what KiCad 10.0.8 saves from it,
/// SOURCE with Eco1.User shown as User.Eco1, and with User.1's new name.
#[tokio::test]
async fn a_name_kicad_shows_for_another_layer_is_refused_untouched() {
    let shown = "\t\t(21 \"Eco1.User\" user \"User.Eco1\")\n";
    assert!(SOURCE.contains(shown));
    let read = SOURCE.replacen(shown, "\t\t(21 \"Eco1.User\" user)\n", 1);
    let (dir, board) = board_from(&read);
    let saved = dir.path().join("saved.kicad_pcb");
    std::fs::write(
        &saved,
        SOURCE.replacen(
            "\t\t(39 \"User.1\" user)\n",
            "\t\t(39 \"User.1\" user \"User.Eco1\")\n",
            1,
        ),
    )
    .unwrap();
    let ctx = ctx_with_cli(&cli_saving(dir.path(), &saved));
    let result = set_name(&board, "User.1", "User.Eco1", &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    let answer = body(&result);
    assert_eq!(answer["error"]["field"], "user_name", "{answer}");
    assert!(
        answer.to_string().contains("already in use by Eco1.User"),
        "{answer}"
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), read);
}

#[tokio::test]
async fn an_empty_name_is_refused_untouched() {
    let (dir, board) = board_from(SOURCE);
    let result = set_name(&board, "User.1", "", &ctx_with_cli(&noop_cli(dir.path()))).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(body(&result)["error"]["field"], "user_name");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

#[tokio::test]
async fn a_missing_board_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let result = set_name(&board, "User.1", "Notes", &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("file_not_found")
    );
    assert!(!board.exists());
}

#[tokio::test]
async fn a_name_the_layer_already_has_writes_nothing() {
    let (dir, board) = board_from(SOURCE);
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    for (layer, user_name) in [("User.1", "User.1"), ("Eco1.User", "User.Eco1")] {
        let result = set_name(&board, layer, user_name, &ctx).await;
        assert!(!result.is_error, "{}", body(&result));
        assert_eq!(body(&result)["changed"], false);
    }
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

#[tokio::test]
async fn without_a_working_kicad_cli_nothing_is_written() {
    let (dir, board) = board_from(SOURCE);
    let ctx = ctx_with_cli(&failing_cli(dir.path()));
    let result = set_name(&board, "User.1", "Fab Drawing", &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

#[tokio::test]
async fn kicad_reading_another_name_blocks_the_write() {
    let (dir, board) = board_from(SOURCE);
    // KiCad "saves" the copy without the name.
    let unchanged = dir.path().join("unchanged.kicad_pcb");
    std::fs::write(&unchanged, SOURCE).unwrap();
    let ctx = ctx_with_cli(&cli_saving(dir.path(), &unchanged));
    let result = set_name(&board, "User.1", "Fab Drawing", &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert!(
        body(&result)
            .to_string()
            .contains("names User.1 'User.1', not 'Fab Drawing'"),
        "{}",
        body(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

/// Refused before kicad-cli runs: this one fails.
#[tokio::test]
async fn a_board_held_open_in_kicad_is_refused() {
    let (dir, board) = board_from(SOURCE);
    let server = spawn_kicad_holding_board(&board.canonicalize().unwrap(), |_| None);
    let mut ctx = ctx_talking_to(server.address().to_string());
    ctx.config.kicad_cli = failing_cli(dir.path()).display().to_string();
    let result = set_name(&board, "User.1", "Fab Drawing", &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

/// The second check: KiCad may open the board while kicad-cli loads the copy.
#[tokio::test]
async fn a_board_kicad_opens_during_the_check_is_refused_untouched() {
    let (dir, board) = board_from(SOURCE);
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
    let result = set_name(&board, "User.1", "Fab Drawing", &ctx_with_cli(&cli)).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("unsafe_file_fallback"),
        "{}",
        body(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SOURCE);
}

#[tokio::test]
async fn a_board_saved_after_the_read_is_left_as_saved() {
    use crate::tools::write_hook;
    let (dir, board) = board_from(SOURCE);
    let saved = format!("{SOURCE}\n");
    write_hook::set(saved.clone());
    let result = set_name(
        &board,
        "User.1",
        "Fab Drawing",
        &ctx_with_cli(&noop_cli(dir.path())),
    )
    .await;
    assert!(!write_hook::armed());
    assert_eq!(extract_error_kind(&result).as_deref(), Some("conflict"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), saved);
}

/// KiCad never writes a board without a layer table: SOURCE with its table
/// cut out.
#[tokio::test]
async fn a_board_without_a_layer_table_is_refused() {
    let start = SOURCE.find("\t(layers\n").unwrap();
    let end = start + SOURCE[start..].find("\n\t)\n").unwrap() + "\n\t)\n".len();
    let text = format!("{}{}", &SOURCE[..start], &SOURCE[end..]);
    let (dir, board) = board_from(&text);
    let result = set_name(
        &board,
        "User.1",
        "Notes",
        &ctx_with_cli(&noop_cli(dir.path())),
    )
    .await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("malformed_file")
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), text);
}

/// A table that parses but does not open as `(layers` is not edited in place.
#[tokio::test]
async fn a_table_not_in_standard_form_is_refused_untouched() {
    let text = SOURCE.replacen("\t(layers\n", "\t( layers\n", 1);
    let (dir, board) = board_from(&text);
    let result = set_name(
        &board,
        "User.1",
        "Notes",
        &ctx_with_cli(&noop_cli(dir.path())),
    )
    .await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), text);
}

/// The last case is a board that does not parse, which KiCad never writes.
#[test]
fn a_board_that_reads_back_otherwise_is_reported() {
    assert_eq!(
        layer_name_mismatch(NAMED, "User.1", Some("Fab Drawing")),
        None
    );
    assert_eq!(layer_name_mismatch(NAMED, "F.Cu", None), None);
    let other = layer_name_mismatch(SOURCE, "User.1", Some("Fab Drawing")).unwrap();
    assert!(other.contains("names User.1 'User.1'"), "{other}");
    assert!(layer_name_mismatch(SOURCE, "User.3", Some("Notes")).is_some());
    assert!(layer_name_mismatch("(kicad_pcb", "User.1", None).is_some());
}

/// Live, against a real kicad-cli: KiCad's own load and save of each
/// written board leaves it as written; a name KiCad does not keep, a
/// technical layer's own name, is refused; and so is the name KiCad shows
/// for a technical layer add_layer wrote without one.
///
///     KICAD_CLI=… cargo test -p copperpour-tools-pcb --lib layer_name -- --ignored
#[tokio::test]
#[ignore = "needs a real kicad-cli"]
async fn live_kicad_keeps_the_written_names() {
    let cli = PathBuf::from(std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into()));
    let (_dir, board) = board_from(SOURCE);
    let ctx = ctx_with_cli(&cli);
    for (layer, user_name) in [
        ("User.1", "Fab Drawing"),
        ("In1.Cu", "GND"),
        ("Eco1.User", "Notes"),
        ("User.2", "Assembly Top"),
        ("F.Cu", "Top"),
        ("F.Cu", "F.Cu"),
    ] {
        let result = set_name(&board, layer, user_name, &ctx).await;
        assert!(!result.is_error, "{}", body(&result));
        let ours = std::fs::read_to_string(&board).unwrap();
        crate::tools::cli::resave_board(&cli.display().to_string(), &board)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&board).unwrap(), ours, "{layer}");
    }
    // KiCad shows a technical layer without a user name under its display
    // name, so it saves Eco1.User's own name as `User.Eco1`.
    let result = set_name(&board, "Eco1.User", "Eco1.User", &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert!(
        body(&result).to_string().contains("'User.Eco1'"),
        "{}",
        body(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), NAMED);

    // Eco1.User as add_layer writes it, with no user name: KiCad shows it as
    // User.Eco1, so that name is in use.
    let read = SOURCE.replacen(
        "\t\t(21 \"Eco1.User\" user \"User.Eco1\")\n",
        "\t\t(21 \"Eco1.User\" user)\n",
        1,
    );
    assert_ne!(read, SOURCE);
    let (_dir, board) = board_from(&read);
    let result = set_name(&board, "User.1", "User.Eco1", &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert!(
        body(&result)
            .to_string()
            .contains("already in use by Eco1.User"),
        "{}",
        body(&result)
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), read);
}
