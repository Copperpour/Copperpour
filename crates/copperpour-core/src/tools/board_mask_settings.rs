//! `get_solder_mask_settings` and `set_solder_mask_settings`: the board's
//! Board Setup > Solder Mask/Paste mask values.
//!
//! KiCad keeps them in the board file's `(setup …)`, not the project file:
//! `pad_to_mask_clearance` (the expansion), `solder_mask_min_width` (written
//! only when not zero) and `allow_soldermask_bridges_in_footprints`
//! (`PCB_IO_KICAD_SEXPR::formatSetup`; the order is shown by
//! `tests/fixtures/solder_mask_settings_kicad10.kicad_pcb`). KiCad 10's IPC API
//! has no command for board design settings (`BoardDesignRules` is an empty
//! message), so the write is to a board KiCad does not hold open, as
//! `set_board_stackup` does: a dry run returns a `plan_revision`, kicad-cli
//! first loads and saves a copy and the write is refused unless KiCad reads
//! back every value, and the written file is read back.

use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::pcb_board::{refuse_if_board_open_in_kicad, FILE_ONLY_EDIT_WARNING};
use crate::tools::pcb_board_outline::mm_text;
use crate::tools::{
    get_path, invalid_arg, mutation_outcome_uncertain, opt_bool_flag, replace_if_unchanged,
    BoardAccess, ToolContext, ToolDef,
};
use anyhow::Context;
use copperpour_sexp::parser::{parse_sexp, SexpNode};
use copperpour_sexp::writer::{
    direct_children_with_tag, find_block_starts, find_block_with_leading_whitespace,
    read_consistent,
};
use copperpour_sexp::SexpError;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

const OPERATION: &str = "set_solder_mask_settings";
const READ_FAILED: &str = "The solder mask settings could not be read from";
const MAX_PARSE_ERROR_CHARS: usize = 200;
const EXPANSION: &str = "pad_to_mask_clearance";
const MIN_WIDTH: &str = "solder_mask_min_width";
const BRIDGES: &str = "allow_soldermask_bridges_in_footprints";
/// The expansion accepted, in mm. KiCad's own reading of the value is the
/// final word: the kicad-cli round trip refuses anything it changes.
const EXPANSION_RANGE_MM: (f64, f64) = (-1.0, 1.0);
const MIN_WIDTH_RANGE_MM: (f64, f64) = (0.0, 10.0);
/// The board file format that added `allow_soldermask_bridges_in_footprints`
/// to `(setup …)` ("Add allow-soldermask-bridges-in-FPs flag",
/// `SEXPR_BOARD_FILE_VERSION` history in `pcb_io_kicad_sexpr.h`). A board
/// saved in an older format goes to a KiCad whose parser refuses the node,
/// so it is not written.
const BRIDGES_FLAG_VERSION: u64 = 20220815;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![get_tool(), set_tool()]
}

fn get_tool() -> ToolDef {
    tool!(
        "get_solder_mask_settings",
        "Read the board's solder mask settings (Board Setup > Solder Mask/Paste) from the \
         saved .kicad_pcb: the mask expansion (pad_to_mask_clearance), the minimum mask web \
         width, whether solder mask bridges are allowed inside footprints, the mask colours in \
         the stackup, and how many pads and footprints override the expansion with their own \
         margin. Unsaved KiCad editor changes are excluded.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" }
            },
            "required": ["board"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_get(args, ctx).await }
    )
    .with_board_access(BoardAccess::SavedSnapshot)
}

fn set_tool() -> ToolDef {
    tool!(
        "set_solder_mask_settings",
        "Set the board's solder mask settings (Board Setup > Solder Mask/Paste) in a board \
         KiCad does not hold open: 'expansion_mm' (pad_to_mask_clearance; JLCPCB asks for 0, \
         1:1 openings), 'min_web_width_mm' (solder_mask_min_width) and \
         'allow_bridges_in_footprints'. A value left out is kept. Pads and footprints with \
         their own mask margin keep it. The default dry run returns the current and new values \
         and a plan_revision; apply with dry_run=false and that plan_revision as \
         expected_plan_revision. kicad-cli first loads and saves a copy, and nothing is \
         written unless KiCad reads back every value; the written board is read back. KiCad \
         10's IPC API cannot set these, so a board open in KiCad is refused, as is a board \
         saved in a format older than KiCad 7's.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "expansion_mm": { "type": "number", "minimum": EXPANSION_RANGE_MM.0, "maximum": EXPANSION_RANGE_MM.1, "description": "Solder mask expansion round every pad, in mm (pad_to_mask_clearance)" },
                "min_web_width_mm": { "type": "number", "minimum": MIN_WIDTH_RANGE_MM.0, "maximum": MIN_WIDTH_RANGE_MM.1, "description": "Minimum solder mask web width in mm; KiCad merges openings closer than this when it plots (solder_mask_min_width)" },
                "allow_bridges_in_footprints": { "type": "boolean", "description": "Allow solder mask bridges between pads of one footprint" },
                "dry_run": { "type": "boolean", "default": true, "description": "Plan only (default); false applies" },
                "expected_plan_revision": { "type": "string", "description": "Required for apply; the plan_revision of a current dry run" }
            },
            "required": ["board"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_set(args, ctx).await }
    )
    .with_board_access(BoardAccess::ClosedBoardOnly)
}

// ─── Reading ──────────────────────────────────────────────────────────────────

/// The three values, in nanometres as KiCad stores lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MaskSettings {
    expansion_nm: i64,
    min_width_nm: i64,
    bridges: bool,
}

impl MaskSettings {
    fn json(&self) -> Value {
        json!({
            "expansion_mm": self.expansion_nm as f64 / 1e6,
            "min_web_width_mm": self.min_width_nm as f64 / 1e6,
            "allow_bridges_in_footprints": self.bridges,
        })
    }
}

fn nm(mm: f64) -> i64 {
    (mm * 1e6).round() as i64
}

fn length(setup: &SexpNode, tag: &str) -> Result<i64, String> {
    match setup.find(tag) {
        None => Ok(0),
        Some(node) => node
            .get(1)
            .and_then(SexpNode::as_str)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(nm)
            .ok_or_else(|| format!("({tag} …) does not hold a length")),
    }
}

fn parse_error_summary(error: &SexpError) -> String {
    let raw = error.to_string();
    let mut chars = raw.chars();
    let prefix: String = chars.by_ref().take(MAX_PARSE_ERROR_CHARS).collect();
    if chars.next().is_some() {
        format!("the board does not parse: {prefix}…")
    } else {
        format!("the board does not parse: {prefix}")
    }
}

/// The values a board text holds; KiCad's defaults (0, 0, no) for nodes it
/// leaves out.
fn read_settings(text: &str) -> Result<MaskSettings, String> {
    let tree = parse_sexp(text).map_err(|error| parse_error_summary(&error))?;
    let setup = tree
        .find("setup")
        .ok_or("the board has no (setup …) block")?;
    let bridges = match setup.find(BRIDGES) {
        None => false,
        Some(node) => match node.get(1).and_then(SexpNode::as_str) {
            Some("yes") => true,
            Some("no") => false,
            _ => return Err(format!("({BRIDGES} …) is neither yes nor no")),
        },
    };
    Ok(MaskSettings {
        expansion_nm: length(setup, EXPANSION)?,
        min_width_nm: length(setup, MIN_WIDTH)?,
        bridges,
    })
}

/// Pads and footprints whose own `solder_mask_margin` overrides the board's
/// expansion, and the stackup's mask colours.
fn context(text: &str) -> Value {
    let Ok(tree) = parse_sexp(text) else {
        return Value::Null;
    };
    let mut footprints = Vec::new();
    let mut pads = 0usize;
    for fp in tree.find_all("footprint") {
        let reference = copperpour_sexp::board::footprint_reference(fp).unwrap_or_default();
        if fp.find("solder_mask_margin").is_some() {
            footprints.push(reference.clone());
        }
        pads += fp
            .find_all("pad")
            .iter()
            .filter(|pad| pad.find("solder_mask_margin").is_some())
            .count();
    }
    let mut colors = serde_json::Map::new();
    if let Some(stackup) = tree.find("setup").and_then(|s| s.find("stackup")) {
        for layer in stackup.find_all("layer") {
            if let (Some(name), Some(color)) = (
                layer.get(1).and_then(SexpNode::as_str),
                layer.find_str("color"),
            ) {
                if name.ends_with(".Mask") {
                    colors.insert(name.to_string(), json!(color));
                }
            }
        }
    }
    json!({
        "footprints_with_own_margin": footprints.len(),
        "footprints_with_own_margin_examples": footprints.iter().take(10).collect::<Vec<_>>(),
        "pads_with_own_margin": pads,
        "mask_colors": colors,
    })
}

fn read_board(
    board: &Path,
    malformed_action: &str,
) -> anyhow::Result<Result<String, CallToolResult>> {
    match read_consistent(board) {
        Ok(text) => Ok(Ok(text)),
        Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(board),
                format!("Board file not found: '{}'", board.display()),
            )))
        }
        Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData => Ok(Err(
            malformed_board(board, malformed_action, error.to_string()),
        )),
        Err(error) => Err(error.into()),
    }
}

fn malformed_board(board: &Path, action: &str, reason: String) -> CallToolResult {
    let message = format!("{action} '{}': {reason}", board.display());
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: board.display().to_string(),
            reason,
        },
        message,
    )
}

async fn handle_get(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let text = match read_board(&board, READ_FAILED)? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let settings = match read_settings(&text) {
        Ok(settings) => settings,
        Err(reason) => return Ok(malformed_board(&board, READ_FAILED, reason)),
    };
    let mut body = json!({
        "board": board.display().to_string(),
        "solder_mask": settings.json(),
        "overrides": context(&text),
    });
    super::board_source::provenance(
        &mut body,
        json!({ "solder_mask": super::board_source::FROM_SAVED_BOARD }),
        super::board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&body))
}

// ─── Writing ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Request {
    expansion_nm: Option<i64>,
    min_width_nm: Option<i64>,
    bridges: Option<bool>,
}

impl Request {
    fn read(args: &Value) -> Result<Self, CallToolResult> {
        let length = |field: &str, (min, max): (f64, f64)| -> Result<Option<i64>, CallToolResult> {
            match &args[field] {
                Value::Null => Ok(None),
                value => {
                    let mm = value
                        .as_f64()
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| invalid_arg(field, "must be a number of millimetres"))?;
                    if !(min..=max).contains(&mm) {
                        return Err(invalid_arg(
                            field,
                            &format!("must be between {min} and {max} mm, got {mm}"),
                        ));
                    }
                    Ok(Some(nm(mm)))
                }
            }
        };
        let request = Request {
            expansion_nm: length("expansion_mm", EXPANSION_RANGE_MM)?,
            min_width_nm: length("min_web_width_mm", MIN_WIDTH_RANGE_MM)?,
            bridges: opt_bool_flag(args, "allow_bridges_in_footprints")?,
        };
        if request == Request::default() {
            return Err(invalid_arg(
                "expansion_mm",
                "give at least one of expansion_mm, min_web_width_mm, allow_bridges_in_footprints",
            ));
        }
        Ok(request)
    }

    fn applied_to(&self, current: MaskSettings) -> MaskSettings {
        MaskSettings {
            expansion_nm: self.expansion_nm.unwrap_or(current.expansion_nm),
            min_width_nm: self.min_width_nm.unwrap_or(current.min_width_nm),
            bridges: self.bridges.unwrap_or(current.bridges),
        }
    }
}

fn plan_blocked(board: &Path, reason: String) -> CallToolResult {
    let message = format!(
        "{OPERATION} wrote nothing to '{}': {reason}",
        board.display()
    );
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: OPERATION.to_string(),
            reasons: vec![reason],
        },
        message,
    )
}

fn plan_revision(board: &Path, text: &str, target: MaskSettings) -> anyhow::Result<String> {
    let mut digest = Sha256::new();
    digest.update(board.canonicalize()?.to_string_lossy().as_bytes());
    digest.update([0]);
    digest.update(text.as_bytes());
    digest.update([0]);
    digest.update(
        format!(
            "{},{},{}",
            target.expansion_nm, target.min_width_nm, target.bridges
        )
        .as_bytes(),
    );
    Ok(format!("sha256:{}", encode_hex(&digest.finalize())))
}

fn indent_before(text: &str, offset: usize) -> &str {
    let line = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    let lead = &text[line..offset];
    &lead[..lead.len() - lead.trim_start_matches([' ', '\t']).len()]
}

/// `text` with the node `(tag value)` replaced where it stands, or inserted
/// after the first of `after` that `(setup …)` holds, else first in it.
/// `None` for `value` removes the node.
fn put(text: &str, tag: &str, value: Option<String>, after: &[&str]) -> Result<String, String> {
    let setup = *find_block_starts(text, "setup").first().ok_or(
        "the board's (setup …) block is not in standard '(setup' form and cannot be edited in \
         place. Open and save the board in KiCad 10, or run kicad-cli pcb upgrade --force on it, \
         then retry",
    )?;
    let setup_indent = indent_before(text, setup);
    let unit = if setup_indent.is_empty() {
        "\t"
    } else {
        setup_indent
    };
    let indent = format!("{setup_indent}{unit}");
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let existing = direct_children_with_tag(text, "setup", tag)
        .first()
        .copied();
    Ok(match (existing, value) {
        (Some((start, end)), Some(value)) => {
            format!("{}({tag} {value}){}", &text[..start], &text[end..])
        }
        (Some((start, _)), None) => {
            let (from, to) = find_block_with_leading_whitespace(text, start)
                .ok_or_else(|| format!("the ({tag} …) node has no end"))?;
            format!("{}{}", &text[..from], &text[to..])
        }
        (None, None) => text.to_string(),
        (None, Some(value)) => {
            let at = after
                .iter()
                .find_map(|tag| {
                    direct_children_with_tag(text, "setup", tag)
                        .first()
                        .map(|b| b.1)
                })
                .unwrap_or(setup + "(setup".len());
            format!(
                "{}{newline}{indent}({tag} {value}){}",
                &text[..at],
                &text[at..]
            )
        }
    })
}

/// `text` holding `target`, its nodes in the order KiCad writes them.
fn edited(text: &str, target: MaskSettings) -> Result<String, String> {
    let text = put(
        text,
        EXPANSION,
        Some(mm_text(target.expansion_nm)),
        &["stackup"],
    )?;
    // KiCad leaves the minimum web out when it is zero.
    let text = put(
        &text,
        MIN_WIDTH,
        (target.min_width_nm != 0).then(|| mm_text(target.min_width_nm)),
        &[EXPANSION],
    )?;
    put(
        &text,
        BRIDGES,
        Some(if target.bridges { "yes" } else { "no" }.to_string()),
        &[MIN_WIDTH, EXPANSION],
    )
}

/// `None` when kicad-cli loads `next` and saves it holding `target`, else why
/// the write is refused.
async fn kicad_round_trip(
    cli: &str,
    board: &Path,
    next: &str,
    target: MaskSettings,
) -> anyhow::Result<Option<String>> {
    let dir = tempfile::tempdir()?;
    let copy = dir
        .path()
        .join(board.file_name().context("the board path names no file")?);
    tokio::fs::write(&copy, next).await?;
    if let Err(error) = crate::tools::cli::resave_board(cli, &copy).await {
        return Ok(Some(format!(
            "kicad-cli could not load and save a copy with these settings, so KiCad's reading \
             of them is unknown: {error:#}"
        )));
    }
    let saved = tokio::fs::read_to_string(&copy).await?;
    Ok(match read_settings(&saved) {
        Ok(read) if read == target => None,
        Ok(read) => Some(format!(
            "KiCad reads these settings as {}, not {}",
            read.json(),
            target.json()
        )),
        Err(reason) => Some(format!(
            "kicad-cli saved a copy whose settings cannot be read: {reason}"
        )),
    })
}

/// Why a board saved in a format older than [`BRIDGES_FLAG_VERSION`] is not
/// written; `None` for a board KiCad 7 or later saved.
fn older_than_the_bridges_flag(text: &str) -> Option<String> {
    let version = parse_sexp(text)
        .ok()?
        .find_str("version")
        .and_then(|v| v.parse::<u64>().ok());
    if version.is_some_and(|version| version >= BRIDGES_FLAG_VERSION) {
        return None;
    }
    Some(format!(
        "its file format, version {}, is older than {BRIDGES_FLAG_VERSION}, the first with \
         ({BRIDGES} …), and the KiCad that wrote it would refuse the board. Open and save the \
         board in KiCad 10, or run kicad-cli pcb upgrade on it, then retry",
        version.map_or("none".to_string(), |v| v.to_string())
    ))
}

/// Why the board read back after the write does not hold `target`; `None`
/// when it does.
fn written_mismatch(written: &str, target: MaskSettings) -> Option<String> {
    match read_settings(written) {
        Ok(read) if read == target => None,
        Ok(read) => Some(format!("the board reads back {}", read.json())),
        Err(reason) => Some(reason),
    }
}

async fn handle_set(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let dry_run = match opt_bool_flag(args, "dry_run") {
        Ok(value) => value.unwrap_or(true),
        Err(refusal) => return Ok(refusal),
    };
    let expected = match &args["expected_plan_revision"] {
        Value::Null => None,
        Value::String(revision) => Some(revision.clone()),
        _ => return Ok(invalid_arg("expected_plan_revision", "must be a string")),
    };
    if !dry_run && expected.is_none() {
        return Ok(invalid_arg(
            "expected_plan_revision",
            "required when dry_run is false",
        ));
    }
    let request = match Request::read(args) {
        Ok(request) => request,
        Err(refusal) => return Ok(refusal),
    };
    // KiCad saves the board from memory, which would discard this write.
    if let Some(refusal) = refuse_if_board_open_in_kicad(ctx, &board, "solder mask setting").await?
    {
        return Ok(refusal);
    }

    let set_action = format!("{OPERATION} wrote nothing to");
    let read = match read_board(&board, &set_action)? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let current = match read_settings(&read) {
        Ok(current) => current,
        Err(reason) => return Ok(malformed_board(&board, &set_action, reason)),
    };
    if let Some(reason) = older_than_the_bridges_flag(&read) {
        return Ok(plan_blocked(&board, reason));
    }
    let target = request.applied_to(current);
    let revision = plan_revision(&board, &read, target)?;
    let next = match edited(&read, target) {
        Ok(next) => next,
        // `read_settings` already parsed the board and found `(setup …)`, so an
        // `edited` failure means valid s-expression syntax (e.g. `( setup`) that
        // the text-level block locator cannot patch in place — not a malformed file.
        Err(reason) => return Ok(plan_blocked(&board, reason)),
    };
    let changed = next != read;
    let mut body = json!({
        "board": board.display().to_string(),
        "dry_run": dry_run,
        "plan_revision": revision,
        "source": "file",
        "before": current.json(),
        "after": target.json(),
        "changed": changed,
        "overrides": context(&read),
    });
    if dry_run {
        return Ok(CallToolResult::json(&body));
    }
    if expected.as_deref() != Some(revision.as_str()) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: board.display().to_string(),
                reason: "expected_plan_revision does not match the current plan".to_string(),
            },
            "The plan revision is stale: the board or the request changed since the dry run. \
             Nothing was written; run the dry run again and apply its plan_revision.",
        ));
    }
    if !changed {
        body["readback_verified"] = json!(true);
        return Ok(CallToolResult::json(&body));
    }
    if let Some(reason) = kicad_round_trip(&ctx.config.kicad_cli, &board, &next, target).await? {
        return Ok(plan_blocked(&board, reason));
    }
    // KiCad may have opened the board while kicad-cli loaded the copy.
    if let Some(refusal) = refuse_if_board_open_in_kicad(ctx, &board, "solder mask setting").await?
    {
        return Ok(refusal);
    }
    if let Some(refusal) = replace_if_unchanged(&board, "board", OPERATION, &read, next.clone())? {
        return Ok(refusal);
    }
    let written = match read_consistent(&board) {
        Ok(text) => text,
        Err(error) => {
            return Ok(mutation_outcome_uncertain(
                &board,
                OPERATION,
                format!("the board could not be read back: {error}"),
            ))
        }
    };
    // Defensive: `replace_if_unchanged` has already read back exactly `next`,
    // and `edited` is pinned byte for byte, so only another program writing
    // between the two reads reaches this. `written_mismatch` has its own test.
    if let Some(reason) = written_mismatch(&written, target) {
        return Ok(mutation_outcome_uncertain(&board, OPERATION, reason));
    }
    body["readback_verified"] = json!(true);
    body["warning"] = json!(FILE_ONLY_EDIT_WARNING);
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "board_mask_settings_tests.rs"]
mod tests;
