//! `get_solder_mask_settings` and `set_solder_mask_settings`: the board's
//! Board Setup > Solder Mask/Paste mask values, and whether its vias are filled
//! and capped (IPC-4761 type VII).
//!
//! KiCad keeps all but one in the board file's `(setup …)`:
//! `pad_to_mask_clearance` (the expansion), `solder_mask_min_width` (written
//! only when not zero) and `allow_soldermask_bridges_in_footprints`
//! (`PCB_IO_KICAD_SEXPR::formatSetup`; the order is shown by
//! `tests/fixtures/solder_mask_settings_kicad10.kicad_pcb`). The same function
//! always writes `capping` and `filling`, after `plugging`; a board without
//! them has neither. They are the board's default for a via that says nothing
//! itself. KiCad 10's IPC API
//! has no command for board design settings (`BoardDesignRules` is an empty
//! message), so the write is to a board KiCad does not hold open, as
//! `set_board_stackup` does: a dry run returns a `plan_revision`, kicad-cli
//! first loads and saves a copy and the write is refused unless KiCad reads
//! back every value, and the written file is read back.
//!
//! The solder mask to copper clearance stands in the sibling `.kicad_pro`
//! (`board.design_settings.rules.solder_mask_to_copper_clearance`, mm). No
//! kicad-cli load and save shows it, and one call writes one file, so it is set
//! in a call of its own, as `set_design_rules` writes the project.

use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::pcb_board::{
    FILE_ONLY_EDIT_WARNING, refuse_if_board_open_in_kicad, refuse_if_project_locked_by_kicad,
    write_project_if_unchanged,
};
use crate::tools::pcb_board_outline::mm_text;
use crate::tools::{
    BoardAccess, ToolContext, ToolDef, get_path, invalid_arg, mutation_outcome_uncertain,
    opt_bool_flag, read_optional_file_or_refusal, replace_if_unchanged,
};
use anyhow::Context;
use copperpour_ipc::builders::{mm_to_nm, nm_to_mm};
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use copperpour_sexp::writer::{
    direct_children_with_tag, find_block_starts, find_block_with_leading_whitespace,
    read_consistent,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

const OPERATION: &str = "set_solder_mask_settings";
const READ_FAILED: &str = "The solder mask settings could not be read from";
const EXPANSION: &str = "pad_to_mask_clearance";
const MIN_WIDTH: &str = "solder_mask_min_width";
const BRIDGES: &str = "allow_soldermask_bridges_in_footprints";
/// The expansion accepted, in mm. KiCad's own reading of the value is the
/// final word: the kicad-cli round trip refuses anything it changes.
const EXPANSION_RANGE_MM: (f64, f64) = (-1.0, 1.0);
const MIN_WIDTH_RANGE_MM: (f64, f64) = (0.0, 10.0);
const CAPPING: &str = "capping";
const FILLING: &str = "filling";
const MASK_TO_COPPER: &str = "mask_to_copper_clearance_mm";
const MASK_TO_COPPER_KEY: [&str; 4] = [
    "board",
    "design_settings",
    "rules",
    "solder_mask_to_copper_clearance",
];
/// KiCad's own range: it loads a value outside it as 0, without a word.
const MASK_TO_COPPER_RANGE_MM: (f64, f64) = (0.0, 25.0);
/// The board file format that added `allow_soldermask_bridges_in_footprints`
/// to `(setup …)` ("Add allow-soldermask-bridges-in-FPs flag",
/// `SEXPR_BOARD_FILE_VERSION` history in `pcb_io_kicad_sexpr.h`). A board
/// saved in an older format goes to a KiCad whose parser refuses the node,
/// so it is not written.
const BRIDGES_FLAG_VERSION: u64 = 20220815;
/// The board file format that added `capping` and `filling` to `(setup …)`
/// ("ipc-4761 via protection features", same history).
const VIA_PROTECTION_VERSION: u64 = 20250228;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![get_tool(), set_tool()]
}

fn get_tool() -> ToolDef {
    tool!(
        "get_solder_mask_settings",
        "Read the board's solder mask settings (Board Setup > Solder Mask/Paste) from the \
         saved .kicad_pcb: the mask expansion (pad_to_mask_clearance), the minimum mask web \
         width, whether solder mask bridges are allowed inside footprints, whether vias are \
         filled and capped by the board's default (true only if both are; via_capping and \
         via_filling are added when they differ), the mask colours in \
         the stackup, and how many pads and footprints override the expansion with their own \
         margin; and from the sibling .kicad_pro the solder mask to copper clearance, 0 where \
         it holds none. Unsaved KiCad editor changes are excluded.",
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
         1:1 openings), 'min_web_width_mm' (solder_mask_min_width), \
         'allow_bridges_in_footprints', 'vias_filled_and_capped' and \
         'mask_to_copper_clearance_mm'. A value left out is kept. \
         'vias_filled_and_capped' sets the board's default (capping …) and (filling …), \
         IPC-4761 type VII, and needs format 20250228 or later; KiCad 10's drill, IPC-2581, \
         ODB++ and STEP exports read only each via's own setting, not this default, so tell \
         the fab too. Pads and footprints with \
         their own mask margin keep it. The default dry run returns the current and new values \
         and a plan_revision; apply with dry_run=false and that plan_revision as \
         expected_plan_revision. kicad-cli first loads and saves a copy, and nothing is \
         written unless KiCad reads back every value; the written board is read back. KiCad \
         10's IPC API cannot set these, so a board open in KiCad is refused, as is a board \
         saved in a format older than KiCad 7's. 'mask_to_copper_clearance_mm' stands in the \
         sibling .kicad_pro, not the board, so it is set in a call of its own: no kicad-cli or \
         board format check, and a project that is missing or that KiCad holds is refused.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "expansion_mm": { "type": "number", "minimum": EXPANSION_RANGE_MM.0, "maximum": EXPANSION_RANGE_MM.1, "description": "Solder mask expansion round every pad, in mm (pad_to_mask_clearance)" },
                "min_web_width_mm": { "type": "number", "minimum": MIN_WIDTH_RANGE_MM.0, "maximum": MIN_WIDTH_RANGE_MM.1, "description": "Minimum solder mask web width in mm; KiCad merges openings closer than this when it plots (solder_mask_min_width)" },
                "allow_bridges_in_footprints": { "type": "boolean", "description": "Allow solder mask bridges between pads of one footprint" },
                "vias_filled_and_capped": { "type": "boolean", "description": "Board default: vias are filled and capped (sets both capping and filling)" },
                "mask_to_copper_clearance_mm": { "type": "number", "minimum": MASK_TO_COPPER_RANGE_MM.0, "maximum": MASK_TO_COPPER_RANGE_MM.1, "description": "Solder mask to copper clearance in mm, in the sibling .kicad_pro; set in a call of its own" },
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

/// The board file's values, lengths in nanometres as KiCad stores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MaskSettings {
    expansion_nm: i64,
    min_width_nm: i64,
    bridges: bool,
    capping: bool,
    filling: bool,
}

impl MaskSettings {
    fn json(&self) -> Value {
        let mut values = json!({
            "expansion_mm": nm_to_mm(self.expansion_nm),
            "min_web_width_mm": nm_to_mm(self.min_width_nm),
            "allow_bridges_in_footprints": self.bridges,
            "vias_filled_and_capped": self.capping && self.filling,
        });
        if self.capping != self.filling {
            values["via_capping"] = json!(self.capping);
            values["via_filling"] = json!(self.filling);
        }
        values
    }
}

fn length(setup: &SexpNode, tag: &str) -> Result<i64, String> {
    match setup.find(tag) {
        None => Ok(0),
        Some(node) => node
            .get(1)
            .and_then(SexpNode::as_str)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(mm_to_nm)
            .ok_or_else(|| format!("({tag} …) does not hold a length")),
    }
}

fn flag(setup: &SexpNode, tag: &str) -> Result<bool, String> {
    match setup.find(tag) {
        None => Ok(false),
        Some(node) => match node.get(1).and_then(SexpNode::as_str) {
            Some("yes") => Ok(true),
            Some("no") => Ok(false),
            _ => Err(format!("({tag} …) is neither yes nor no")),
        },
    }
}

/// The values a board text holds; KiCad's defaults (0 and no) for nodes it
/// leaves out.
fn read_settings(text: &str) -> Result<MaskSettings, String> {
    let tree = parse_sexp(text).map_err(|error| format!("the board does not parse: {error}"))?;
    let setup = tree
        .find("setup")
        .ok_or("the board has no (setup …) block")?;
    Ok(MaskSettings {
        expansion_nm: length(setup, EXPANSION)?,
        min_width_nm: length(setup, MIN_WIDTH)?,
        bridges: flag(setup, BRIDGES)?,
        capping: flag(setup, CAPPING)?,
        filling: flag(setup, FILLING)?,
    })
}

/// The project and its mask to copper clearance in nanometres, 0 where KiCad
/// reads 0: no such key, or a value outside its range.
fn parse_project(text: &str) -> Result<(Value, i64), String> {
    let project: Value = serde_json::from_str(text)
        .map_err(|error| format!("the project does not parse: {error}"))?;
    let mut node = &project;
    for (depth, key) in MASK_TO_COPPER_KEY.iter().enumerate() {
        let object = node.as_object().ok_or_else(|| match depth {
            0 => "the project is not an object".to_string(),
            _ => format!("{} is not an object", MASK_TO_COPPER_KEY[..depth].join(".")),
        })?;
        match object.get(*key) {
            Some(next) => node = next,
            None => return Ok((project, 0)),
        }
    }
    let nm = node
        .as_f64()
        .map(mm_to_nm)
        .ok_or_else(|| format!("{} is not a number", MASK_TO_COPPER_KEY.join(".")))?;
    let (min, max) = MASK_TO_COPPER_RANGE_MM;
    let loaded = (mm_to_nm(min)..=mm_to_nm(max)).contains(&nm);
    Ok((project, if loaded { nm } else { 0 }))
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
            ) && name.ends_with(".Mask")
            {
                colors.insert(name.to_string(), json!(color));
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
    super::read_file_or_refusal(board, "Board file", malformed_action)
}

fn malformed(path: &Path, action: &str, reason: String) -> CallToolResult {
    let message = format!("{action} '{}': {reason}", path.display());
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: path.display().to_string(),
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
        Err(reason) => return Ok(malformed(&board, READ_FAILED, reason)),
    };
    let project_path = board.with_extension("kicad_pro");
    let project = match read_optional_file_or_refusal(&project_path, READ_FAILED)? {
        Ok(project) => project,
        Err(refusal) => return Ok(refusal),
    };
    let mask_to_copper = match project.as_deref().map(parse_project) {
        None => 0,
        Some(Ok((_, nm))) => nm,
        Some(Err(reason)) => return Ok(malformed(&project_path, READ_FAILED, reason)),
    };
    let mut body = json!({
        "board": board.display().to_string(),
        "solder_mask": settings.json(),
        "overrides": context(&text),
    });
    body["solder_mask"][MASK_TO_COPPER] = json!(nm_to_mm(mask_to_copper));
    super::board_source::provenance(
        &mut body,
        json!({
            "solder_mask": super::board_source::FROM_SAVED_BOARD,
            MASK_TO_COPPER: super::board_source::FROM_PROJECT_FILE,
        }),
        super::board_source::saved_board_and_project_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&body))
}

// ─── Writing ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Request {
    expansion_nm: Option<i64>,
    min_width_nm: Option<i64>,
    bridges: Option<bool>,
    vias_filled_and_capped: Option<bool>,
    mask_to_copper_nm: Option<i64>,
}

impl Request {
    fn read(args: &Value) -> Result<Self, CallToolResult> {
        let length = |field: &str, (min, max): (f64, f64)| -> Result<Option<i64>, CallToolResult> {
            match &args[field] {
                Value::Null => Ok(None),
                value => {
                    let mm = value
                        .as_f64()
                        .ok_or_else(|| invalid_arg(field, "must be a number of millimetres"))?;
                    if !(min..=max).contains(&mm) {
                        return Err(invalid_arg(
                            field,
                            format!("must be between {min} and {max} mm, got {mm}"),
                        ));
                    }
                    Ok(Some(mm_to_nm(mm)))
                }
            }
        };
        let request = Request {
            expansion_nm: length("expansion_mm", EXPANSION_RANGE_MM)?,
            min_width_nm: length("min_web_width_mm", MIN_WIDTH_RANGE_MM)?,
            bridges: opt_bool_flag(args, "allow_bridges_in_footprints")?,
            vias_filled_and_capped: opt_bool_flag(args, "vias_filled_and_capped")?,
            mask_to_copper_nm: length("mask_to_copper_clearance_mm", MASK_TO_COPPER_RANGE_MM)?,
        };
        if request == Request::default() {
            return Err(invalid_arg(
                "expansion_mm",
                "give at least one of expansion_mm, min_web_width_mm, \
                 allow_bridges_in_footprints, vias_filled_and_capped, mask_to_copper_clearance_mm",
            ));
        }
        if request.mask_to_copper_nm.is_some() && request.changes_board() {
            return Err(invalid_arg(
                MASK_TO_COPPER,
                "stands in the project file; set it in a call of its own",
            ));
        }
        Ok(request)
    }

    fn changes_board(&self) -> bool {
        self.expansion_nm.is_some()
            || self.min_width_nm.is_some()
            || self.bridges.is_some()
            || self.vias_filled_and_capped.is_some()
    }

    fn applied_to(&self, current: MaskSettings) -> MaskSettings {
        MaskSettings {
            expansion_nm: self.expansion_nm.unwrap_or(current.expansion_nm),
            min_width_nm: self.min_width_nm.unwrap_or(current.min_width_nm),
            bridges: self.bridges.unwrap_or(current.bridges),
            capping: self.vias_filled_and_capped.unwrap_or(current.capping),
            filling: self.vias_filled_and_capped.unwrap_or(current.filling),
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

/// The revision of a plan to write `target` over `text`, the file at `path`.
fn plan_revision(path: &Path, text: &str, target: &str) -> anyhow::Result<String> {
    let mut digest = Sha256::new();
    digest.update(path.canonicalize()?.to_string_lossy().as_bytes());
    digest.update([0]);
    digest.update(text.as_bytes());
    digest.update([0]);
    digest.update(target.as_bytes());
    Ok(format!("sha256:{}", encode_hex(&digest.finalize())))
}

/// The answer to an apply whose revision is not the current plan's.
fn stale(path: &Path, what: &str) -> CallToolResult {
    crate::tools::stale_plan_result(
        path,
        &format!(
            "The plan revision is stale: the {what} or the request changed since the dry run. \
             Nothing was written; run the dry run again and apply its plan_revision."
        ),
    )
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
    let current = read_settings(text)?;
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
    let yes_no = |value: bool| Some(if value { "yes" } else { "no" }.to_string());
    let mut text = put(
        &text,
        BRIDGES,
        yes_no(target.bridges),
        &[MIN_WIDTH, EXPANSION],
    )?;
    // Only a change is written: a board in an older format without these
    // nodes must not get them from a request that leaves them out.
    if target.capping != current.capping {
        let after = ["plugging", "covering", "tenting", BRIDGES];
        text = put(&text, CAPPING, yes_no(target.capping), &after)?;
    }
    if target.filling != current.filling {
        text = put(&text, FILLING, yes_no(target.filling), &[CAPPING])?;
    }
    Ok(text)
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

/// Why a board saved in a format older than `first`, the first with
/// `(node …)`, is not written; `None` for a board in that format or a later one.
fn older_than(text: &str, first: u64, node: &str) -> Option<String> {
    let version = parse_sexp(text)
        .ok()?
        .find_str("version")
        .and_then(|v| v.parse::<u64>().ok());
    if version.is_some_and(|version| version >= first) {
        return None;
    }
    Some(format!(
        "its file format, version {}, is older than {first}, the first with \
         ({node} …), and the KiCad that wrote it would refuse the board. Open and save the \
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
    if let Some(nm) = request.mask_to_copper_nm {
        let apply = expected.as_deref().filter(|_| !dry_run);
        return set_mask_to_copper(&board, nm, apply, &set_action);
    }
    let read = match read_board(&board, &set_action)? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let current = match read_settings(&read) {
        Ok(current) => current,
        Err(reason) => return Ok(malformed(&board, &set_action, reason)),
    };
    if let Some(reason) = older_than(&read, BRIDGES_FLAG_VERSION, BRIDGES).or_else(|| {
        request
            .vias_filled_and_capped
            .and_then(|_| older_than(&read, VIA_PROTECTION_VERSION, CAPPING))
    }) {
        return Ok(plan_blocked(&board, reason));
    }
    let target = request.applied_to(current);
    let values = format!(
        "{},{},{},{},{}",
        target.expansion_nm, target.min_width_nm, target.bridges, target.capping, target.filling
    );
    let revision = plan_revision(&board, &read, &values)?;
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
        return Ok(stale(&board, "board"));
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
            ));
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

/// `set_solder_mask_settings` for the one value the project file holds.
/// `apply` is the revision to apply, `None` for a dry run.
fn set_mask_to_copper(
    board: &Path,
    target: i64,
    apply: Option<&str>,
    set_action: &str,
) -> anyhow::Result<CallToolResult> {
    if let Err(refusal) = read_board(board, set_action)? {
        return Ok(refusal);
    }
    let project_path = board.with_extension("kicad_pro");
    if let Some(refusal) = refuse_if_project_locked_by_kicad(&project_path, "solder mask setting") {
        return Ok(refusal);
    }
    let read = match super::read_file_or_refusal(&project_path, "Project file", set_action)? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let (mut project, current) = match parse_project(&read) {
        Ok(parsed) => parsed,
        Err(reason) => return Ok(malformed(&project_path, set_action, reason)),
    };
    let changed = current != target;
    let revision = plan_revision(&project_path, &read, &target.to_string())?;
    let mut body = json!({
        "board": board.display().to_string(),
        "project": project_path.display().to_string(),
        "dry_run": apply.is_none(),
        "plan_revision": revision,
        "source": "file",
        "before": { MASK_TO_COPPER: nm_to_mm(current) },
        "after": { MASK_TO_COPPER: nm_to_mm(target) },
        "changed": changed,
    });
    let Some(expected) = apply else {
        return Ok(CallToolResult::json(&body));
    };
    if expected != revision {
        return Ok(stale(&project_path, "project"));
    }
    if changed {
        // `parse_project` found an object, or nothing, at every step of the path.
        let [board_key, settings, rules, clearance] = MASK_TO_COPPER_KEY;
        project[board_key][settings][rules][clearance] = json!(nm_to_mm(target));
        if let Some(refusal) =
            write_project_if_unchanged(&project_path, OPERATION, &read, &project)?
        {
            return Ok(refusal);
        }
    }
    // The project's writer reads back the bytes it wrote.
    body["readback_verified"] = json!(true);
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "board_mask_settings_tests.rs"]
mod tests;
