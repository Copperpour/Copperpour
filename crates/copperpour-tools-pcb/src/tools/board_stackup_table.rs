//! `add_stackup_table`: place KiCad's 7-column physical stackup table on a board layer (#908).
//!
//! Matches KiCad 10's `Build_Board_Stackup_Table` in English: layer name, type,
//! material, thickness, color, epsilon_r, and loss tangent. Prefers live IPC
//! `CreateItems` (KiCad 10.0.7+), dropping the commit and answering
//! `unsupported_capability` when KiCad rejects the `Table` type, and falls back
//! to a revision-checked saved-file edit only when KiCad does not hold the board
//! open. Both paths read the placed table back before reporting success.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_stackup_set::{
    copper_stack, read_stack_raw, CANONICAL_LAYERS_VERSION, DIELECTRIC_EPSILON_R,
    DIELECTRIC_LOSS_TANGENT, DIELECTRIC_MATERIAL, MASK_EPSILON_R, MASK_THICKNESS_NM,
};
use crate::tools::pcb_board::{
    attempt_ipc_write_in, board_layer_arg, entry_indent, read_saved_board_for, write_board_edits,
    BoardWrite,
};
use crate::tools::{
    get_path, invalid_arg, mm_text, mutation_outcome_uncertain, require_f64, BoardAccess,
    ToolContext, ToolDef,
};
use copperpour_ipc::builders::{
    self, build_board_table, mm_to_nm, nm_to_mm, pack_any, BoardTableCellSpec, BoardTableSpec,
    BOARD_TABLE_BORDER_WIDTH_NM, BOARD_TABLE_CELL_MARGIN_NM, BOARD_TABLE_DATA_STROKE_NM,
    BOARD_TABLE_HEADER_STROKE_NM, BOARD_TABLE_TEXT_SIZE_NM,
};
use copperpour_ipc::client::{
    ApiStatusError, CreateItemRejection, IpcOutcomeUnknown, ItemRejection, KiCadIpcClient,
};
use copperpour_ipc::proto::kiapi;
use copperpour_sexp::layers;
use copperpour_sexp::parser::{parse_sexp, SexpNode};
use copperpour_sexp::title_block::quote;
use copperpour_sexp::writer::{new_uuid, read_consistent, SexpEdit};
use prost::Message;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const OPERATION: &str = "add_stackup_table";

const HEADERS: [&str; 7] = [
    "Layer Name",
    "Type",
    "Material",
    "Thickness",
    "Color",
    "Epsilon R",
    "Loss Tangent",
];

const RIGHT_ALIGNED: [bool; 7] = [false, false, false, true, false, true, true];

const DEFAULT_COPPER_THICKNESS_NM: i64 = 35_000;
const DEFAULT_BOARD_THICKNESS_NM: i64 = 1_600_000;
const ROW_HEIGHT_NM: i32 = 4_000_000;
const WIDTH_ROUND_NM: i64 = 500_000;
const WIDTH_PADDING_NM: i64 = 1_000_000;
const NOT_SPECIFIED: &str = "Not specified";

/// Display units for the thickness column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Units {
    Mm,
    Mils,
}

impl Units {
    fn as_str(self) -> &'static str {
        match self {
            Self::Mm => "mm",
            Self::Mils => "mils",
        }
    }
}

/// Sentinel returned inside `run_commit_checked` so an unsupported `Table`
/// type drops the empty commit cleanly before reporting `unsupported_capability`.
#[derive(Debug)]
struct TableTypeUnsupported;

impl std::fmt::Display for TableTypeUnsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("running KiCad does not support creating PCB tables")
    }
}

impl std::error::Error for TableTypeUnsupported {}

/// A validated table ready to serialize over IPC or as S-expression text.
#[derive(Debug, Clone)]
struct BuiltTable {
    layer: String,
    column_widths_nm: Vec<i32>,
    row_heights_nm: Vec<i32>,
    cells: Vec<BoardTableCellSpec>,
}

/// Observed table state read back after creation.
#[derive(Debug, Clone)]
struct ObservedTable {
    uuid: String,
    layer: String,
    x_nm: i64,
    y_nm: i64,
    column_count: usize,
    column_widths_nm: Vec<i32>,
    row_heights_nm: Vec<i32>,
    rows: Vec<Vec<String>>,
}

impl ObservedTable {
    fn to_json(&self, board: &Path, units: Units, source: &str, saved: bool) -> Value {
        let width_nm: i64 = self.column_widths_nm.iter().map(|&w| i64::from(w)).sum();
        let height_nm: i64 = self.row_heights_nm.iter().map(|&h| i64::from(h)).sum();
        json!({
            "board": board.display().to_string(),
            "uuid": self.uuid,
            "layer": self.layer,
            "units": units.as_str(),
            "x_mm": nm_to_mm(self.x_nm),
            "y_mm": nm_to_mm(self.y_nm),
            "width_mm": nm_to_mm(width_nm),
            "height_mm": nm_to_mm(height_nm),
            "column_count": self.column_count,
            "row_count": self.rows.len(),
            "column_widths_mm": self.column_widths_nm.iter().map(|&w| nm_to_mm(i64::from(w))).collect::<Vec<_>>(),
            "row_heights_mm": self.row_heights_nm.iter().map(|&h| nm_to_mm(i64::from(h))).collect::<Vec<_>>(),
            "rows": self.rows,
            "source": source,
            "saved": saved,
        })
    }
}

/// Refusal encountered while reading or laying out a stackup table.
#[derive(Debug)]
enum BuildError {
    Malformed(String),
    Blocked(String),
    InvalidArg { field: &'static str, reason: String },
}

impl BuildError {
    fn into_result(self, board: &Path) -> CallToolResult {
        match self {
            Self::Malformed(reason) => CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "{OPERATION} wrote nothing to '{}': {reason}",
                    board.display()
                ),
            ),
            Self::Blocked(reason) => plan_blocked(format!(
                "{OPERATION} wrote nothing to '{}': {reason}",
                board.display()
            )),
            Self::InvalidArg { field, reason } => invalid_arg(field, reason),
        }
    }
}

enum LiveOutcome {
    Created(ObservedTable),
    Unsupported { kicad_version: Option<String> },
    Build(BuildError),
    Uncertain(String),
}

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "add_stackup_table",
        "Place KiCad's 7-column physical stackup table (Layer Name, Type, Material, \
         Thickness, Color, Epsilon R, Loss Tangent) on an enabled board layer with \
         English headers and values matching Build_Board_Stackup_Table. The placed \
         table is a static snapshot and does not auto-update when the stackup changes \
         later. Places the table live over IPC on KiCad 10.0.7+ (older releases return \
         unsupported_capability without modifying the file), and edits the saved board \
         file only when KiCad does not hold it open. Reads the placed table back before \
         reporting success.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "layer": { "type": "string", "description": "Enabled canonical KiCad layer name (or fixed alias such as 'User.Drawings'); 'Rescue' is refused" },
                "x": { "type": "number", "description": "Top-left X coordinate in mm" },
                "y": { "type": "number", "description": "Top-left Y coordinate in mm" },
                "units": {
                    "type": "string",
                    "enum": ["mm", "mils"],
                    "default": "mm",
                    "description": "Display units for the Thickness column"
                }
            },
            "required": ["board", "layer", "x", "y"]
        }),
        |args, ctx| async move { handle_add_stackup_table(args, ctx).await }
    )
    .with_board_access(BoardAccess::LivePreferredWithFallback)
}

async fn handle_add_stackup_table(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let layer = match board_layer_arg(args, None) {
        Ok(layer) => layer,
        Err(refusal) => return Ok(refusal),
    };
    if layer == "Rescue" {
        return Ok(invalid_arg(
            "layer",
            "KiCad does not keep the Rescue layer; choose an enabled board layer",
        ));
    }
    let x = match require_f64(args, "x") {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };
    let y = match require_f64(args, "y") {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };
    let x_nm = match coord_nm("x", x) {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };
    let y_nm = match coord_nm("y", y) {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };
    let units = match parse_units(args) {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };

    let ipc_layer = layer.clone();
    let fallback_reason =
        match attempt_ipc_write_in(ctx, &board_path, "stackup table", move |client, doc| {
            place_live(client, doc, &ipc_layer, x_nm, y_nm, units)
        })
        .await?
        {
            BoardWrite::Ipc(LiveOutcome::Created(observed)) => {
                return Ok(CallToolResult::json(&observed.to_json(
                    &board_path,
                    units,
                    "ipc",
                    false,
                )));
            }
            BoardWrite::Ipc(LiveOutcome::Unsupported { kicad_version }) => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::UnsupportedCapability {
                        capability: OPERATION.to_string(),
                        kicad_version,
                    },
                    format!(
                        "The running KiCad does not support creating PCB tables live (added in \
                         KiCad 10.0.7). It may hold '{}' open, so the board file was not modified.",
                        board_path.display()
                    ),
                ));
            }
            BoardWrite::Ipc(LiveOutcome::Build(err)) => return Ok(err.into_result(&board_path)),
            BoardWrite::Ipc(LiveOutcome::Uncertain(reason)) => {
                return Ok(live_mutation_outcome_uncertain(&board_path, reason));
            }
            BoardWrite::Refused(refusal) => return Ok(refusal),
            BoardWrite::File(reason) => reason,
        };

    let content = match read_saved_board_for(&board_path, "written")? {
        Ok(content) => content,
        Err(refusal) => return Ok(refusal),
    };
    let table = match build_from_source(&content, &layer, x_nm, y_nm, units) {
        Ok(table) => table,
        Err(err) => return Ok(err.into_result(&board_path)),
    };
    let table_uuid = new_uuid();
    let indent = entry_indent(&content, 0).unwrap_or_else(|| "\t".to_string());
    let mut block = format_table_sexp(&table, &table_uuid, &indent);
    let close_pos = content.rfind(')').unwrap_or(content.len());
    if !content[..close_pos].ends_with('\n') {
        block.insert(0, '\n');
    }
    if let Some(conflict) = write_board_edits(
        &board_path,
        OPERATION,
        content,
        vec![SexpEdit::insert(close_pos, block)],
    )? {
        return Ok(conflict);
    }

    let observed = match read_consistent(&board_path)
        .map_err(|error| format!("the saved board could not be re-read: {error}"))
        .and_then(|after| verify_saved_table(&after, &table_uuid, &table))
    {
        Ok(observed) => observed,
        Err(reason) => {
            return Ok(mutation_outcome_uncertain(
                &board_path,
                OPERATION,
                format!("table {table_uuid}: {reason}"),
            ));
        }
    };

    let mut body = observed.to_json(&board_path, units, "file", true);
    body["fallback_reason"] = fallback_reason.evidence();
    body["warning"] = json!(fallback_reason.warning());
    Ok(CallToolResult::json(&body))
}

fn live_mutation_outcome_uncertain(board_path: &Path, reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: OPERATION.to_string(),
            path: board_path.display().to_string(),
            reason: reason.clone(),
        },
        format!(
            "add_stackup_table committed a mutation to the live board in KiCad, but immediate \
             readback did not prove the requested result. Inspect the open board '{}' in KiCad \
             before retrying (if committed, it is one KiCad undo step; the saved file on disk \
             was not modified). {reason}",
            board_path.display()
        ),
    )
}

fn plan_blocked(message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: OPERATION.to_string(),
            reasons: vec![message.clone()],
        },
        message,
    )
}

fn parse_units(args: &Value) -> Result<Units, CallToolResult> {
    match args.get("units") {
        None => Ok(Units::Mm),
        Some(Value::String(value)) => match value.as_str() {
            "mm" => Ok(Units::Mm),
            "mils" => Ok(Units::Mils),
            other => Err(invalid_arg(
                "units",
                format!("must be 'mm' or 'mils'; got '{other}'"),
            )),
        },
        Some(_) => Err(invalid_arg("units", "must be 'mm' or 'mils'")),
    }
}

fn coord_nm(field: &'static str, mm: f64) -> Result<i64, CallToolResult> {
    let nm = (mm * 1_000_000.0).round();
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&nm) {
        return Err(invalid_arg(
            field,
            "is outside KiCad's board coordinate range (±2147.483647 mm)",
        ));
    }
    Ok(nm as i64)
}

fn check_i32_coord(field: &'static str, value_nm: i64) -> Result<(), BuildError> {
    if !(i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&value_nm) {
        return Err(BuildError::InvalidArg {
            field,
            reason: "table extends outside KiCad's board coordinate range (±2147.483647 mm)"
                .to_string(),
        });
    }
    Ok(())
}

// ─── Live IPC path ───────────────────────────────────────────────────────────

fn place_live(
    client: &KiCadIpcClient,
    document: kiapi::common::types::DocumentSpecifier,
    layer: &str,
    x_nm: i64,
    y_nm: i64,
    units: Units,
) -> anyhow::Result<LiveOutcome> {
    let live_sexp = match client.save_document_to_string_in(document.clone()) {
        Ok(text) => text,
        Err(error) => {
            if ApiStatusError::from_error(&error).is_some_and(ApiStatusError::is_unsupported) {
                return Ok(LiveOutcome::Unsupported {
                    kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
                });
            }
            return Err(error);
        }
    };
    let table = match build_from_source(&live_sexp, layer, x_nm, y_nm, units) {
        Ok(table) => table,
        Err(err) => return Ok(LiveOutcome::Build(err)),
    };
    let message = build_board_table(&BoardTableSpec {
        layer: &table.layer,
        column_count: HEADERS.len() as i32,
        column_widths_nm: &table.column_widths_nm,
        row_heights_nm: &table.row_heights_nm,
        cells: &table.cells,
    })?;
    let any = pack_any(&message, "kiapi.board.types.Table");
    let commit_doc = document.clone();
    let created = client.run_commit_checked("Add stackup table", move |scoped| {
        let mut results = scoped.create_items_in_reporting(commit_doc, vec![any])?;
        let creation = results
            .pop()
            .ok_or_else(|| anyhow::anyhow!("CreateItems returned no result for stackup table"))?;
        if creation.status == "ISC_INVALID_TYPE" {
            return Err(TableTypeUnsupported.into());
        }
        if !creation.created {
            let code = kiapi::common::commands::ItemStatusCode::from_str_name(&creation.status)
                .unwrap_or(kiapi::common::commands::ItemStatusCode::IscUnknown);
            let diagnostic = format!(
                "KiCad created 0 of 1 requested items: item 0: {} ({})",
                creation.status, creation.error_message
            );
            return Err(ItemRejection::Create {
                requested_count: 1,
                reported_created_count: 0,
                rejected_items: vec![CreateItemRejection {
                    reply_index: 0,
                    status: code,
                    error_message: creation.error_message,
                }],
                diagnostic,
            }
            .into());
        }
        Ok(creation.item)
    });

    let item = match created {
        Ok(item) => item,
        Err(error) => {
            // `run_commit_checked` wraps `operation_error` in `IpcOutcomeUnknown`
            // when `EndCommit(CmaDrop)` fails (commit.rs), so check it before
            // `downcast_ref::<TableTypeUnsupported>()` / `ApiStatusError`.
            if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
                return Err(error);
            }
            if error.downcast_ref::<TableTypeUnsupported>().is_some()
                || ApiStatusError::from_error(&error).is_some_and(ApiStatusError::is_unsupported)
            {
                return Ok(LiveOutcome::Unsupported {
                    kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
                });
            }
            return Err(error);
        }
    };

    let uuid = item
        .as_ref()
        .filter(|any| builders::any_is(any, "kiapi.board.types.Table"))
        .and_then(|any| kiapi::board::types::Table::decode(any.value.as_slice()).ok())
        .and_then(|t| t.id)
        .map(|id| id.value)
        .filter(|id| !id.is_empty());
    let Some(uuid) = uuid else {
        return Ok(LiveOutcome::Uncertain(
            "KiCad accepted the table creation but did not return its assigned UUID".to_string(),
        ));
    };

    let readback = match client.get_items_by_id_in(document, std::slice::from_ref(&uuid)) {
        Ok(items) => items,
        Err(error) => {
            return Ok(LiveOutcome::Uncertain(format!(
                "table {uuid} was committed, but readback failed: {error:#}"
            )));
        }
    };
    match verify_live_table(&readback, &uuid, &table) {
        Ok(observed) => Ok(LiveOutcome::Created(observed)),
        Err(reason) => Ok(LiveOutcome::Uncertain(format!(
            "table {uuid} was committed, but readback did not match: {reason}"
        ))),
    }
}

fn verify_live_table(
    items: &[prost_types::Any],
    expected_uuid: &str,
    expected: &BuiltTable,
) -> Result<ObservedTable, String> {
    let any = items
        .iter()
        .find(|item| builders::any_is(item, "kiapi.board.types.Table"))
        .ok_or_else(|| format!("readback did not contain Table {expected_uuid}"))?;
    let table = kiapi::board::types::Table::decode(any.value.as_slice())
        .map_err(|error| format!("readback Table {expected_uuid} failed to decode: {error}"))?;
    let uuid = table
        .id
        .map(|id| id.value)
        .ok_or_else(|| format!("readback Table {expected_uuid} has no id"))?;
    if uuid != expected_uuid {
        return Err(format!(
            "readback returned Table {uuid}, not {expected_uuid}"
        ));
    }
    let layer = kiapi::board::types::BoardLayer::try_from(table.layer)
        .ok()
        .and_then(builders::layer_name)
        .ok_or_else(|| format!("readback Table {uuid} has unknown layer {}", table.layer))?
        .to_string();
    if layer != expected.layer {
        return Err(format!(
            "readback Table {uuid} is on layer '{layer}', not '{}'",
            expected.layer
        ));
    }
    if table.column_count != HEADERS.len() as i32 {
        return Err(format!(
            "readback Table {uuid} has column_count {}, not {}",
            table.column_count,
            HEADERS.len()
        ));
    }
    if table.column_widths != expected.column_widths_nm {
        return Err(format!(
            "readback Table {uuid} has column_widths {:?}, not {:?}",
            table.column_widths, expected.column_widths_nm
        ));
    }
    if table.row_heights != expected.row_heights_nm {
        return Err(format!(
            "readback Table {uuid} has row_heights {:?}, not {:?}",
            table.row_heights, expected.row_heights_nm
        ));
    }
    if table.cells.len() != expected.cells.len() {
        return Err(format!(
            "readback Table {uuid} has {} cells, not {}",
            table.cells.len(),
            expected.cells.len()
        ));
    }

    let mut rows = Vec::with_capacity(expected.row_heights_nm.len());
    let mut row = Vec::with_capacity(HEADERS.len());
    let mut x_nm = 0;
    let mut y_nm = 0;
    for (idx, (cell, exp)) in table.cells.iter().zip(&expected.cells).enumerate() {
        if cell.column_span != 1 || cell.row_span != 1 {
            return Err(format!(
                "readback cell {idx} has span {}x{}, not 1x1",
                cell.column_span, cell.row_span
            ));
        }
        let board_tb = cell
            .text_box
            .as_ref()
            .ok_or_else(|| format!("readback cell {idx} has no text_box"))?;
        let cell_layer = kiapi::board::types::BoardLayer::try_from(board_tb.layer)
            .ok()
            .and_then(builders::layer_name)
            .ok_or_else(|| format!("readback cell {idx} has unknown layer {}", board_tb.layer))?;
        if cell_layer != expected.layer {
            return Err(format!(
                "readback cell {idx} is on layer '{cell_layer}', not '{}'",
                expected.layer
            ));
        }
        let tb = board_tb
            .textbox
            .as_ref()
            .ok_or_else(|| format!("readback cell {idx} has no textbox geometry"))?;
        let tl = tb
            .top_left
            .as_ref()
            .ok_or_else(|| format!("readback cell {idx} has no top_left"))?;
        let br = tb
            .bottom_right
            .as_ref()
            .ok_or_else(|| format!("readback cell {idx} has no bottom_right"))?;
        if (tl.x_nm, tl.y_nm) != exp.top_left_nm || (br.x_nm, br.y_nm) != exp.bottom_right_nm {
            return Err(format!(
                "readback cell {idx} bounds ({}, {})..({}, {}) do not match {:?}..{:?}",
                tl.x_nm, tl.y_nm, br.x_nm, br.y_nm, exp.top_left_nm, exp.bottom_right_nm
            ));
        }
        if tb.text != exp.text {
            return Err(format!(
                "readback cell {idx} text {:?} does not match {:?}",
                tb.text, exp.text
            ));
        }
        if idx == 0 {
            x_nm = tl.x_nm;
            y_nm = tl.y_nm;
        }
        row.push(tb.text.clone());
        if row.len() == HEADERS.len() {
            rows.push(std::mem::take(&mut row));
        }
    }
    Ok(ObservedTable {
        uuid,
        layer,
        x_nm,
        y_nm,
        column_count: table.column_count as usize,
        column_widths_nm: table.column_widths,
        row_heights_nm: table.row_heights,
        rows,
    })
}

// ─── Stackup synchronization & layout ────────────────────────────────────────

fn build_from_source(
    source: &str,
    layer: &str,
    x_nm: i64,
    y_nm: i64,
    units: Units,
) -> Result<BuiltTable, BuildError> {
    let tree = parse_sexp(source).map_err(|e| BuildError::Malformed(e.to_string()))?;
    if tree.head() != Some("kicad_pcb") {
        return Err(BuildError::Malformed(
            "the file root is not (kicad_pcb ...)".to_string(),
        ));
    }
    if tree.find("layers").is_none() {
        return Err(BuildError::Malformed(
            "the board has no (layers ...) section".to_string(),
        ));
    }
    let version = tree.find_str("version").and_then(|v| v.parse::<u64>().ok());
    if version.is_none_or(|v| v < CANONICAL_LAYERS_VERSION) {
        return Err(BuildError::Blocked(format!(
            "board file format version {} is older than {CANONICAL_LAYERS_VERSION}; open and save \
             it in KiCad 10 first",
            version.map_or_else(|| "none".to_string(), |v| v.to_string())
        )));
    }
    let board_layers = layers::layers(&tree);
    let enabled_names: Vec<String> = board_layers.iter().map(|l| l.name.clone()).collect();
    let enabled_set: BTreeSet<&str> = enabled_names.iter().map(String::as_str).collect();
    if !enabled_set.contains(layer) {
        return Err(BuildError::InvalidArg {
            field: "layer",
            reason: format!("layer '{layer}' is not enabled on the board"),
        });
    }
    let copper = copper_stack(&enabled_names).map_err(BuildError::Blocked)?;

    let user_names: BTreeMap<&str, &str> = board_layers
        .iter()
        .filter_map(|l| l.user_name.as_deref().map(|u| (l.name.as_str(), u)))
        .collect();
    let display_name = |name: &str| user_names.get(name).copied().unwrap_or(name).to_string();

    let board_thickness_nm = match tree.find("general").and_then(|g| g.find("thickness")) {
        Some(node) => {
            let mm = node.get_f64(1).ok_or_else(|| {
                BuildError::Malformed("board (general (thickness ...)) is not a number".to_string())
            })?;
            let rounded = (mm * 1_000_000.0).round();
            if !(1.0..=f64::from(i32::MAX)).contains(&rounded) {
                return Err(BuildError::Malformed(format!(
                    "board (general (thickness {mm})) is outside KiCad's positive thickness range"
                )));
            }
            rounded as i64
        }
        None => DEFAULT_BOARD_THICKNESS_NM,
    };
    let cu_count = copper.len() as i64;
    let sm_count =
        i64::from(enabled_set.contains("F.Mask")) + i64::from(enabled_set.contains("B.Mask"));
    let diel_count = cu_count - 1;
    let default_diel_thickness_nm = (board_thickness_nm
        - DEFAULT_COPPER_THICKNESS_NM * cu_count
        - MASK_THICKNESS_NM * sm_count)
        / diel_count;

    let parsed = tree
        .find("setup")
        .and_then(|setup| setup.find("stackup"))
        .map(read_stack_raw);
    let mut by_name = BTreeMap::new();
    let mut dielectrics = Vec::new();
    if let Some(stack) = &parsed {
        for entry in &stack.entries {
            if enabled_set.contains(entry.name.as_str()) {
                by_name.insert(entry.name.as_str(), entry);
            } else {
                dielectrics.push(entry);
            }
        }
    }

    let mut rows: Vec<[String; 7]> = Vec::new();
    rows.push(HEADERS.map(str::to_string));

    let push_surface = |name: &str,
                        default_type: &str,
                        is_mask: bool,
                        is_silk: bool,
                        rows: &mut Vec<[String; 7]>| {
        if !enabled_set.contains(name) {
            return;
        }
        let entry = by_name.get(name).copied();
        let sub = entry.and_then(|e| e.sublayers.first());
        let type_name = entry
            .map(|e| e.type_name.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or(default_type);
        let default_text = if is_mask || is_silk {
            NOT_SPECIFIED
        } else {
            ""
        };
        let material = sub
            .and_then(|s| s.material.as_deref())
            .unwrap_or(default_text);
        let color = sub.and_then(|s| s.color.as_deref()).unwrap_or(default_text);
        let thickness = if is_mask {
            format_thickness(
                sub.and_then(|s| s.thickness_nm)
                    .unwrap_or(MASK_THICKNESS_NM),
                units,
            )
        } else {
            NOT_SPECIFIED.to_string()
        };
        let default_er = if is_mask { MASK_EPSILON_R } else { 1.0 };
        let default_tan = 0.0;
        let epsilon_r = format_unscaled(sub.and_then(|s| s.epsilon_r).unwrap_or(default_er));
        let loss_tangent = format_unscaled(sub.and_then(|s| s.loss_tangent).unwrap_or(default_tan));
        rows.push([
            display_name(name),
            initial_caps(type_name),
            material.to_string(),
            thickness,
            color.to_string(),
            epsilon_r,
            loss_tangent,
        ]);
    };

    push_surface("F.SilkS", "Top Silk Screen", false, true, &mut rows);
    push_surface("F.Paste", "Top Solder Paste", false, false, &mut rows);
    push_surface("F.Mask", "Top Solder Mask", true, false, &mut rows);

    for (i, cu_name) in copper.iter().enumerate() {
        let entry = by_name.get(cu_name.as_str()).copied();
        let sub = entry.and_then(|e| e.sublayers.first());
        let type_name = entry
            .map(|e| e.type_name.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or("copper");
        let thickness_nm = sub
            .and_then(|s| s.thickness_nm)
            .unwrap_or(DEFAULT_COPPER_THICKNESS_NM);
        rows.push([
            display_name(cu_name),
            initial_caps(type_name),
            sub.and_then(|s| s.material.as_deref())
                .unwrap_or_default()
                .to_string(),
            format_thickness(thickness_nm, units),
            sub.and_then(|s| s.color.as_deref())
                .unwrap_or_default()
                .to_string(),
            format_unscaled(sub.and_then(|s| s.epsilon_r).unwrap_or(1.0)),
            format_unscaled(sub.and_then(|s| s.loss_tangent).unwrap_or(0.0)),
        ]);

        if i + 1 == copper.len() {
            continue;
        }
        let diel_idx = i + 1;
        match dielectrics.get(i).copied() {
            Some(entry) => {
                // KiCad's BOARD_STACKUP_ITEM(BS_ITEM_TYPE_DIELECTRIC) ctor sets
                // m_TypeName = "core" for every parsed dielectric that omits (type).
                let type_name = if entry.type_name.is_empty() {
                    "core"
                } else {
                    entry.type_name.as_str()
                };
                let count = entry.sublayers.len();
                for (sub_idx, sub) in entry.sublayers.iter().enumerate() {
                    let name = if count == 1 {
                        format!("Dielectric {diel_idx}")
                    } else {
                        format!("Dielectric {diel_idx} ({}/{count})", sub_idx + 1)
                    };
                    let (material, color, thickness_nm, er, tan) = if sub_idx == 0 {
                        (
                            sub.material
                                .as_deref()
                                .unwrap_or(DIELECTRIC_MATERIAL)
                                .to_string(),
                            sub.color.as_deref().unwrap_or(NOT_SPECIFIED).to_string(),
                            sub.thickness_nm.unwrap_or(default_diel_thickness_nm),
                            sub.epsilon_r.unwrap_or(DIELECTRIC_EPSILON_R),
                            sub.loss_tangent.unwrap_or(DIELECTRIC_LOSS_TANGENT),
                        )
                    } else {
                        (
                            sub.material.as_deref().unwrap_or_default().to_string(),
                            sub.color.as_deref().unwrap_or_default().to_string(),
                            sub.thickness_nm.unwrap_or(0),
                            sub.epsilon_r.unwrap_or(1.0),
                            sub.loss_tangent.unwrap_or(0.0),
                        )
                    };
                    rows.push([
                        name,
                        initial_caps(type_name),
                        material,
                        format_thickness(thickness_nm, units),
                        color,
                        format_unscaled(er),
                        format_unscaled(tan),
                    ]);
                }
            }
            None => {
                let default_type = if diel_idx % 2 == 1 { "core" } else { "prepreg" };
                rows.push([
                    format!("Dielectric {diel_idx}"),
                    initial_caps(default_type),
                    DIELECTRIC_MATERIAL.to_string(),
                    format_thickness(default_diel_thickness_nm, units),
                    NOT_SPECIFIED.to_string(),
                    format_unscaled(DIELECTRIC_EPSILON_R),
                    format_unscaled(DIELECTRIC_LOSS_TANGENT),
                ]);
            }
        }
    }

    push_surface("B.Mask", "Bottom Solder Mask", true, false, &mut rows);
    push_surface("B.Paste", "Bottom Solder Paste", false, false, &mut rows);
    push_surface("B.SilkS", "Bottom Silk Screen", false, true, &mut rows);

    let column_widths_nm = compute_column_widths(&rows)?;
    let row_heights_nm = vec![ROW_HEIGHT_NM; rows.len()];
    let total_width_nm: i64 = column_widths_nm.iter().map(|&w| i64::from(w)).sum();
    let total_height_nm: i64 = row_heights_nm.iter().map(|&h| i64::from(h)).sum();
    check_i32_coord("x", x_nm + total_width_nm)?;
    check_i32_coord("y", y_nm + total_height_nm)?;

    let mut cells = Vec::with_capacity(rows.len() * HEADERS.len());
    let mut cur_y = y_nm;
    for (row_idx, row) in rows.iter().enumerate() {
        let h = i64::from(row_heights_nm[row_idx]);
        let mut cur_x = x_nm;
        for (col_idx, text) in row.iter().enumerate() {
            let w = i64::from(column_widths_nm[col_idx]);
            cells.push(BoardTableCellSpec {
                text: text.clone(),
                top_left_nm: (cur_x, cur_y),
                bottom_right_nm: (cur_x + w, cur_y + h),
                // KiCad's addHeaderCell leaves all header cells left-aligned;
                // only data cells right-align numeric columns.
                right_aligned: row_idx > 0 && RIGHT_ALIGNED[col_idx],
                header: row_idx == 0,
            });
            cur_x += w;
        }
        cur_y += h;
    }

    Ok(BuiltTable {
        layer: layer.to_string(),
        column_widths_nm,
        row_heights_nm,
        cells,
    })
}

fn compute_column_widths(rows: &[[String; 7]]) -> Result<Vec<i32>, BuildError> {
    let mut widths = Vec::with_capacity(HEADERS.len());
    for col in 0..HEADERS.len() {
        let max_chars = rows
            .iter()
            .map(|r| r[col].chars().count())
            .max()
            .unwrap_or(1)
            .max(1);
        let raw_nm = max_chars as i64 * BOARD_TABLE_TEXT_SIZE_NM
            + 2 * BOARD_TABLE_CELL_MARGIN_NM
            + WIDTH_PADDING_NM;
        let rounded_nm = ((raw_nm + WIDTH_ROUND_NM - 1) / WIDTH_ROUND_NM) * WIDTH_ROUND_NM;
        let width_i32 = i32::try_from(rounded_nm).map_err(|_| {
            BuildError::Blocked(format!(
                "column '{0}' width exceeds KiCad's board coordinate range",
                HEADERS[col]
            ))
        })?;
        widths.push(width_i32);
    }
    Ok(widths)
}

fn initial_caps(s: &str) -> String {
    let mut words = s.split(' ').filter(|w| !w.is_empty());
    let mut out = String::new();
    if let Some(first) = words.next() {
        let mut chars = first.chars();
        if let Some(c) = chars.next() {
            for up in c.to_uppercase() {
                out.push(up);
            }
        }
        for c in chars {
            for low in c.to_lowercase() {
                out.push(low);
            }
        }
    }
    for word in words {
        out.push(' ');
        for c in word.chars() {
            for low in c.to_lowercase() {
                out.push(low);
            }
        }
    }
    out
}

fn trim_decimal(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        "0".to_string()
    } else {
        s
    }
}

fn format_unscaled(val: f64) -> String {
    trim_decimal(format!("{val:.10}"))
}

fn format_thickness(thickness_nm: i64, units: Units) -> String {
    match units {
        Units::Mm => format!(
            "{} mm",
            trim_decimal(format!("{:.10}", nm_to_mm(thickness_nm)))
        ),
        Units::Mils => {
            // 1 nm = 1 / 25_400 ≈ 0.00003937 mils, which rounds to 0.00004 at
            // 5 decimals, so no non-zero integer nm value rounds to "0".
            let mils = thickness_nm as f64 / 25_400.0;
            format!("{} mils", trim_decimal(format!("{mils:.5}")))
        }
    }
}

// ─── S-expression serialization & readback ───────────────────────────────────

fn format_table_sexp(table: &BuiltTable, table_uuid: &str, indent: &str) -> String {
    let i1 = indent;
    let i2 = format!("{indent}{indent}");
    let i3 = format!("{i2}{indent}");
    let i4 = format!("{i3}{indent}");
    let i5 = format!("{i4}{indent}");
    let border_w = mm_text(BOARD_TABLE_BORDER_WIDTH_NM);
    let margin = mm_text(BOARD_TABLE_CELL_MARGIN_NM);
    let text_size = mm_text(BOARD_TABLE_TEXT_SIZE_NM);
    let header_stroke = mm_text(BOARD_TABLE_HEADER_STROKE_NM);
    let data_stroke = mm_text(BOARD_TABLE_DATA_STROKE_NM);

    let col_widths = table
        .column_widths_nm
        .iter()
        .map(|&w| mm_text(i64::from(w)))
        .collect::<Vec<_>>()
        .join(" ");
    let row_heights = table
        .row_heights_nm
        .iter()
        .map(|&h| mm_text(i64::from(h)))
        .collect::<Vec<_>>()
        .join(" ");

    let mut out = format!(
        "{i1}(table\n\
         {i2}(column_count {})\n\
         {i2}(uuid {})\n\
         {i2}(layer {})\n\
         {i2}(border\n\
         {i3}(external yes)\n\
         {i3}(header yes)\n\
         {i3}(stroke\n\
         {i4}(width {border_w})\n\
         {i4}(type default)\n\
         {i3})\n\
         {i2})\n\
         {i2}(separators\n\
         {i3}(rows yes)\n\
         {i3}(cols yes)\n\
         {i3}(stroke\n\
         {i4}(width {border_w})\n\
         {i4}(type default)\n\
         {i3})\n\
         {i2})\n\
         {i2}(column_widths {col_widths})\n\
         {i2}(row_heights {row_heights})\n\
         {i2}(cells\n",
        HEADERS.len(),
        quote(table_uuid),
        quote(&table.layer),
    );
    for cell in &table.cells {
        let cell_uuid = new_uuid();
        let stroke = if cell.header {
            &header_stroke
        } else {
            &data_stroke
        };
        let justify = if cell.right_aligned { "right" } else { "left" };
        out += &format!(
            "{i3}(table_cell {}\n\
             {i4}(start {} {})\n\
             {i4}(end {} {})\n\
             {i4}(margins {margin} {margin} {margin} {margin})\n\
             {i4}(span 1 1)\n\
             {i4}(layer {})\n\
             {i4}(uuid {})\n\
             {i4}(effects\n\
             {i5}(font\n\
             {i5}{i1}(size {text_size} {text_size})\n\
             {i5}{i1}(thickness {stroke})\n\
             {i5})\n\
             {i5}(justify {justify})\n\
             {i4})\n\
             {i3})\n",
            quote(&cell.text),
            mm_text(cell.top_left_nm.0),
            mm_text(cell.top_left_nm.1),
            mm_text(cell.bottom_right_nm.0),
            mm_text(cell.bottom_right_nm.1),
            quote(&table.layer),
            quote(&cell_uuid),
        );
    }
    out += &format!("{i2})\n{i1})\n");
    out
}

fn verify_saved_table(
    content: &str,
    expected_uuid: &str,
    expected: &BuiltTable,
) -> Result<ObservedTable, String> {
    let tree = parse_sexp(content).map_err(|e| format!("the saved board cannot be parsed: {e}"))?;
    if tree.head() != Some("kicad_pcb") {
        return Err("the saved board root is not (kicad_pcb ...)".to_string());
    }
    let node = tree
        .find_all("table")
        .into_iter()
        .find(|n| n.find_str("uuid") == Some(expected_uuid))
        .ok_or_else(|| format!("the saved board has no table {expected_uuid}"))?;
    let column_count = node
        .find("column_count")
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or_else(|| format!("table {expected_uuid} has no column_count"))?;
    if column_count != HEADERS.len() {
        return Err(format!(
            "table {expected_uuid} has column_count {column_count}, not {}",
            HEADERS.len()
        ));
    }
    let layer = node
        .find_str("layer")
        .ok_or_else(|| format!("table {expected_uuid} has no layer"))?
        .to_string();
    if layer != expected.layer {
        return Err(format!(
            "table {expected_uuid} is on layer '{layer}', not '{}'",
            expected.layer
        ));
    }
    let col_widths = read_nm_list(node, "column_widths")?;
    if col_widths != expected.column_widths_nm {
        return Err(format!(
            "table {expected_uuid} has column_widths {col_widths:?}, not {:?}",
            expected.column_widths_nm
        ));
    }
    let row_heights = read_nm_list(node, "row_heights")?;
    if row_heights != expected.row_heights_nm {
        return Err(format!(
            "table {expected_uuid} has row_heights {row_heights:?}, not {:?}",
            expected.row_heights_nm
        ));
    }
    let cells_node = node
        .find("cells")
        .ok_or_else(|| format!("table {expected_uuid} has no (cells ...) block"))?;
    let cells = cells_node.find_all("table_cell");
    if cells.len() != expected.cells.len() {
        return Err(format!(
            "table {expected_uuid} has {} cells, not {}",
            cells.len(),
            expected.cells.len()
        ));
    }

    let mut rows = Vec::with_capacity(row_heights.len());
    let mut row = Vec::with_capacity(HEADERS.len());
    let mut x_nm = 0;
    let mut y_nm = 0;
    for (idx, (cell, exp)) in cells.iter().zip(&expected.cells).enumerate() {
        let text = cell
            .get(1)
            .and_then(|n| n.as_str())
            .ok_or_else(|| format!("saved table cell {idx} has no text"))?;
        if text != exp.text {
            return Err(format!(
                "saved table cell {idx} text {text:?} does not match {:?}",
                exp.text
            ));
        }
        let cell_layer = cell
            .find_str("layer")
            .ok_or_else(|| format!("saved table cell {idx} has no layer"))?;
        if cell_layer != expected.layer {
            return Err(format!(
                "saved table cell {idx} is on layer '{cell_layer}', not '{}'",
                expected.layer
            ));
        }
        let span = cell
            .find("span")
            .and_then(|n| {
                let cols = n.get(1)?.as_str()?.parse::<usize>().ok()?;
                let rows = n.get(2)?.as_str()?.parse::<usize>().ok()?;
                Some((cols, rows))
            })
            .ok_or_else(|| format!("saved table cell {idx} has no (span ...)"))?;
        if span != (1, 1) {
            return Err(format!(
                "saved table cell {idx} has span {}x{}, not 1x1",
                span.0, span.1
            ));
        }
        let start = read_point_nm(cell, "start")
            .ok_or_else(|| format!("saved table cell {idx} has no (start ...)"))?;
        let end = read_point_nm(cell, "end")
            .ok_or_else(|| format!("saved table cell {idx} has no (end ...)"))?;
        if start != exp.top_left_nm || end != exp.bottom_right_nm {
            return Err(format!(
                "saved table cell {idx} bounds {start:?}..{end:?} do not match {:?}..{:?}",
                exp.top_left_nm, exp.bottom_right_nm
            ));
        }
        if idx == 0 {
            (x_nm, y_nm) = start;
        }
        row.push(text.to_string());
        if row.len() == HEADERS.len() {
            rows.push(std::mem::take(&mut row));
        }
    }
    Ok(ObservedTable {
        uuid: expected_uuid.to_string(),
        layer,
        x_nm,
        y_nm,
        column_count,
        column_widths_nm: col_widths,
        row_heights_nm: row_heights,
        rows,
    })
}

fn read_nm_list(node: &SexpNode, tag: &str) -> Result<Vec<i32>, String> {
    let list = node
        .find(tag)
        .ok_or_else(|| format!("table has no ({tag} ...)"))?;
    let children = list
        .children()
        .ok_or_else(|| format!("table ({tag} ...) is not a list"))?;
    children
        .iter()
        .skip(1)
        .map(|item| {
            let mm = item
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .ok_or_else(|| format!("table ({tag} ...) contains a non-number"))?;
            if !mm.is_finite() {
                return Err(format!("table ({tag} ...) contains a non-finite number"));
            }
            i32::try_from(mm_to_nm(mm))
                .map_err(|_| format!("table ({tag} ...) value {mm} exceeds i32 nm"))
        })
        .collect()
}

fn read_point_nm(node: &SexpNode, tag: &str) -> Option<(i64, i64)> {
    let pt = node.find(tag)?;
    let x = pt.get_f64(1)?;
    let y = pt.get_f64(2)?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some((mm_to_nm(x), mm_to_nm(y)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL_TWO_LAYER: &str = r#"(kicad_pcb
	(version 20260206)
	(generator "pcbnew")
	(general
		(thickness 1.6)
	)
	(layers
		(0 "F.Cu" signal)
		(2 "B.Cu" signal)
		(13 "F.Paste" user)
		(15 "B.Paste" user)
		(5 "F.SilkS" user "F.Silkscreen")
		(7 "B.SilkS" user "B.Silkscreen")
		(1 "F.Mask" user)
		(3 "B.Mask" user)
		(17 "Dwgs.User" user "User.Drawings")
	)
	(setup
	)
)
"#;

    fn table_rows(table: &BuiltTable) -> Vec<Vec<&str>> {
        table
            .cells
            .chunks(HEADERS.len())
            .map(|row| row.iter().map(|c| c.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn missing_stackup_block_derives_kicad_defaults() {
        let table = build_from_source(
            MINIMAL_TWO_LAYER,
            "Dwgs.User",
            10_000_000,
            20_000_000,
            Units::Mm,
        )
        .expect("table builds");
        let rows = table_rows(&table);
        assert_eq!(rows.len(), 10, "header + 9 default layers");
        assert_eq!(
            rows[0],
            vec![
                "Layer Name",
                "Type",
                "Material",
                "Thickness",
                "Color",
                "Epsilon R",
                "Loss Tangent",
            ]
        );
        assert_eq!(
            rows[1],
            vec![
                "F.Silkscreen",
                "Top silk screen",
                "Not specified",
                "Not specified",
                "Not specified",
                "1",
                "0"
            ]
        );
        assert_eq!(
            rows[2],
            vec![
                "F.Paste",
                "Top solder paste",
                "",
                "Not specified",
                "",
                "1",
                "0"
            ]
        );
        assert_eq!(
            rows[3],
            vec![
                "F.Mask",
                "Top solder mask",
                "Not specified",
                "0.01 mm",
                "Not specified",
                "3.3",
                "0"
            ]
        );
        assert_eq!(
            rows[4],
            vec!["F.Cu", "Copper", "", "0.035 mm", "", "1", "0"]
        );
        assert_eq!(
            rows[5],
            vec![
                "Dielectric 1",
                "Core",
                "FR4",
                "1.51 mm",
                "Not specified",
                "4.5",
                "0.02"
            ]
        );
        assert_eq!(
            rows[6],
            vec!["B.Cu", "Copper", "", "0.035 mm", "", "1", "0"]
        );
        assert_eq!(
            rows[7],
            vec![
                "B.Mask",
                "Bottom solder mask",
                "Not specified",
                "0.01 mm",
                "Not specified",
                "3.3",
                "0"
            ]
        );
        assert_eq!(
            rows[8],
            vec![
                "B.Paste",
                "Bottom solder paste",
                "",
                "Not specified",
                "",
                "1",
                "0"
            ]
        );
        assert_eq!(
            rows[9],
            vec![
                "B.Silkscreen",
                "Bottom silk screen",
                "Not specified",
                "Not specified",
                "Not specified",
                "1",
                "0"
            ]
        );
    }

    #[test]
    fn explicit_stackup_with_multi_sublayer_dielectric_labels_and_defaults_each_ply() {
        let board = r#"(kicad_pcb
	(version 20260206)
	(general (thickness 1.6))
	(layers
		(0 "F.Cu" signal)
		(4 "In1.Cu" signal)
		(6 "In2.Cu" signal)
		(2 "B.Cu" signal)
		(17 "Dwgs.User" user)
	)
	(setup
		(stackup
			(layer "F.Cu" (type "copper") (thickness 0.035))
			(layer "dielectric 1" (type "prepreg") (thickness 0.1) (material "PR1080") (epsilon_r 3.96) (loss_tangent 0.02) addsublayer (thickness 0.07))
			(layer "In1.Cu" (type "copper") (thickness 0.018))
			(layer "dielectric 2" (type "core") (thickness 1.2) (material "FR4") (epsilon_r 4.3) (loss_tangent 0.02))
			(layer "In2.Cu" (type "copper") (thickness 0.018))
			(layer "dielectric 3" (type "prepreg") (thickness 0.17) (material "PR2116") (epsilon_r 4.1) (loss_tangent 0.02))
			(layer "B.Cu" (type "copper") (thickness 0.035))
		)
	)
)
"#;
        let table = build_from_source(board, "Dwgs.User", 0, 0, Units::Mils).expect("table builds");
        let rows = table_rows(&table);
        assert_eq!(
            rows.len(),
            9,
            "header + 4 copper + 2 plies + 2 single dielectrics"
        );
        assert_eq!(
            rows[2],
            vec![
                "Dielectric 1 (1/2)",
                "Prepreg",
                "PR1080",
                "3.93701 mils",
                "Not specified",
                "3.96",
                "0.02"
            ]
        );
        assert_eq!(
            rows[3],
            vec![
                "Dielectric 1 (2/2)",
                "Prepreg",
                "",
                "2.75591 mils",
                "",
                "1",
                "0"
            ]
        );
        assert_eq!(rows[5][0], "Dielectric 2");
        assert_eq!(rows[7][0], "Dielectric 3");
    }

    #[test]
    fn initial_caps_and_decimal_formatting_match_kicad() {
        assert_eq!(initial_caps("Top Silk Screen"), "Top silk screen");
        assert_eq!(initial_caps("copper"), "Copper");
        assert_eq!(initial_caps("Bottom Solder Mask"), "Bottom solder mask");
        assert_eq!(format_thickness(35_000, Units::Mm), "0.035 mm");
        assert_eq!(format_thickness(35_000, Units::Mils), "1.37795 mils");
        assert_eq!(format_thickness(1, Units::Mils), "0.00004 mils");
        assert_eq!(format_thickness(0, Units::Mm), "0 mm");
        assert_eq!(format_unscaled(-0.0), "0");
        assert_eq!(format_unscaled(4.5), "4.5");
        assert_eq!(format_unscaled(3.3000000000), "3.3");
    }

    #[test]
    fn coordinate_overflow_past_i32_is_refused() {
        let near_max = i64::from(i32::MAX) - 1_000_000;
        let err = match build_from_source(MINIMAL_TWO_LAYER, "Dwgs.User", near_max, 0, Units::Mm) {
            Err(err) => err,
            Ok(_) => panic!("x + width overflows i32"),
        };
        match err {
            BuildError::InvalidArg { field, .. } => assert_eq!(field, "x"),
            _ => panic!("expected invalid arg on x"),
        }
        let err = match build_from_source(MINIMAL_TWO_LAYER, "Dwgs.User", 0, near_max, Units::Mm) {
            Err(err) => err,
            Ok(_) => panic!("y + height overflows i32"),
        };
        match err {
            BuildError::InvalidArg { field, .. } => assert_eq!(field, "y"),
            _ => panic!("expected invalid arg on y"),
        }
        assert!(coord_nm("x", 3000.0).is_err());
        assert!(coord_nm("y", -3000.0).is_err());
        assert!(coord_nm("x", 1e308).is_err());
    }

    #[test]
    fn direct_units_rejections() {
        assert_eq!(parse_units(&json!({})).unwrap(), Units::Mm);
        assert_eq!(parse_units(&json!({ "units": "mm" })).unwrap(), Units::Mm);
        assert_eq!(
            parse_units(&json!({ "units": "mils" })).unwrap(),
            Units::Mils
        );
        for bad in [
            json!({ "units": null }),
            json!({ "units": 42 }),
            json!({ "units": "in" }),
        ] {
            let err = parse_units(&bad).expect_err("must reject invalid units");
            assert!(err.is_error);
        }
    }

    #[test]
    fn header_cells_are_left_aligned_and_data_numeric_cols_are_right_aligned() {
        let table = build_from_source(
            MINIMAL_TWO_LAYER,
            "Dwgs.User",
            10_000_000,
            20_000_000,
            Units::Mm,
        )
        .expect("table builds");
        for col in [3, 5, 6] {
            assert!(
                !table.cells[col].right_aligned,
                "header col {col} must be left-aligned"
            );
            assert!(
                table.cells[HEADERS.len() + col].right_aligned,
                "data col {col} must be right-aligned"
            );
        }
        for col in [0, 1, 2, 4] {
            assert!(
                !table.cells[HEADERS.len() + col].right_aligned,
                "data text col {col} must be left-aligned"
            );
        }
        for col in 0..HEADERS.len() {
            assert!(table.cells[col].header, "row 0 col {col} must be header");
            assert!(
                !table.cells[HEADERS.len() + col].header,
                "row 1 col {col} must be data"
            );
        }
        let sexp = format_table_sexp(&table, "11111111-1111-4111-8111-111111111111", "\t");
        let tree = parse_sexp(&sexp).expect("table sexp parses");
        let cells = tree.find("cells").unwrap().find_all("table_cell");
        fn cell_thickness(cell: &SexpNode) -> Option<&str> {
            cell.find("effects")
                .unwrap()
                .find("font")
                .unwrap()
                .find("thickness")
                .unwrap()
                .get(1)
                .and_then(|n| n.as_str())
        }
        for col in 0..HEADERS.len() {
            assert_eq!(cell_thickness(cells[col]), Some("0.3"));
            assert_eq!(cell_thickness(cells[HEADERS.len() + col]), Some("0.2"));
        }
        for col in [3, 5, 6] {
            let header_justify = cells[col]
                .find("effects")
                .unwrap()
                .find("justify")
                .unwrap()
                .get(1)
                .and_then(|n| n.as_str());
            assert_eq!(header_justify, Some("left"));
            let data_justify = cells[HEADERS.len() + col]
                .find("effects")
                .unwrap()
                .find("justify")
                .unwrap()
                .get(1)
                .and_then(|n| n.as_str());
            assert_eq!(data_justify, Some("right"));
        }
        for col in [0, 1, 2, 4] {
            let data_justify = cells[HEADERS.len() + col]
                .find("effects")
                .unwrap()
                .find("justify")
                .unwrap()
                .get(1)
                .and_then(|n| n.as_str());
            assert_eq!(data_justify, Some("left"));
        }
    }

    #[test]
    fn four_layer_missing_stackup_alternates_core_and_prepreg() {
        let board = r#"(kicad_pcb
	(version 20260206)
	(general (thickness 1.6))
	(layers
		(0 "F.Cu" signal)
		(4 "In1.Cu" signal)
		(6 "In2.Cu" signal)
		(2 "B.Cu" signal)
		(17 "Dwgs.User" user)
	)
	(setup)
)
"#;
        let table = build_from_source(board, "Dwgs.User", 0, 0, Units::Mm).expect("table builds");
        let rows = table_rows(&table);
        assert_eq!(rows[2][0], "Dielectric 1");
        assert_eq!(rows[2][1], "Core");
        assert_eq!(rows[4][0], "Dielectric 2");
        assert_eq!(rows[4][1], "Prepreg");
        assert_eq!(rows[6][0], "Dielectric 3");
        assert_eq!(rows[6][1], "Core");
    }

    #[test]
    fn explicit_not_specified_material_on_dielectric_and_sublayer_is_preserved() {
        let board = r#"(kicad_pcb
	(version 20260206)
	(general (thickness 1.6))
	(layers
		(0 "F.Cu" signal)
		(2 "B.Cu" signal)
		(17 "Dwgs.User" user)
	)
	(setup
		(stackup
			(layer "F.Cu" (type "copper") (thickness 0.035))
			(layer "dielectric 1" (type "core") (thickness 1.0) (material "Not specified") (color "Not specified") addsublayer (thickness 0.53) (material "Not specified"))
			(layer "B.Cu" (type "copper") (thickness 0.035))
		)
	)
)
"#;
        let table = build_from_source(board, "Dwgs.User", 0, 0, Units::Mm).expect("table builds");
        let rows = table_rows(&table);
        assert_eq!(rows[2][0], "Dielectric 1 (1/2)");
        assert_eq!(rows[2][2], "Not specified");
        assert_eq!(rows[2][4], "Not specified");
        assert_eq!(rows[3][0], "Dielectric 1 (2/2)");
        assert_eq!(rows[3][2], "Not specified");
    }

    #[test]
    fn explicit_dielectric_without_type_uses_default_type() {
        let board = MINIMAL_TWO_LAYER.replacen(
            "\t(setup\n\t)",
            "\t(setup\n\t\t(stackup\n\t\t\t(layer \"dielectric 1\" (thickness 1.5))\n\t\t)\n\t)",
            1,
        );
        let table = build_from_source(&board, "Dwgs.User", 0, 0, Units::Mm).expect("table builds");
        let rows = table_rows(&table);
        assert_eq!(rows[5][0], "Dielectric 1");
        assert_eq!(rows[5][1], "Core");
    }

    #[test]
    fn verify_live_table_rejects_mismatched_fields() {
        let expected = build_from_source(
            MINIMAL_TWO_LAYER,
            "Dwgs.User",
            10_000_000,
            20_000_000,
            Units::Mm,
        )
        .expect("table builds");
        let mut valid = build_board_table(&BoardTableSpec {
            layer: &expected.layer,
            column_count: HEADERS.len() as i32,
            column_widths_nm: &expected.column_widths_nm,
            row_heights_nm: &expected.row_heights_nm,
            cells: &expected.cells,
        })
        .expect("proto builds");
        valid.id = Some(kiapi::common::types::Kiid {
            value: "table-1".to_string(),
        });

        let check = |table: &kiapi::board::types::Table| {
            verify_live_table(
                &[pack_any(table, "kiapi.board.types.Table")],
                "table-1",
                &expected,
            )
        };
        assert!(check(&valid).is_ok());

        type TableMutator = fn(&mut kiapi::board::types::Table);
        let cases: [(&str, TableMutator); 11] = [
            ("wrong id", |t| {
                t.id.as_mut().unwrap().value = "other-id".to_string()
            }),
            ("wrong layer", |t| {
                t.layer = kiapi::board::types::BoardLayer::BlFCu as i32
            }),
            ("wrong column_count", |t| t.column_count = 6),
            ("wrong column_widths", |t| t.column_widths[0] += 1_000_000),
            ("wrong row_heights", |t| t.row_heights[0] += 1_000_000),
            ("truncated cells", |t| {
                t.cells.pop();
            }),
            ("wrong cell layer", |t| {
                t.cells[0].text_box.as_mut().unwrap().layer =
                    kiapi::board::types::BoardLayer::BlFCu as i32
            }),
            ("wrong cell top_left", |t| {
                t.cells[0]
                    .text_box
                    .as_mut()
                    .unwrap()
                    .textbox
                    .as_mut()
                    .unwrap()
                    .top_left
                    .as_mut()
                    .unwrap()
                    .x_nm += 1
            }),
            ("wrong cell bottom_right", |t| {
                t.cells[0]
                    .text_box
                    .as_mut()
                    .unwrap()
                    .textbox
                    .as_mut()
                    .unwrap()
                    .bottom_right
                    .as_mut()
                    .unwrap()
                    .x_nm += 1
            }),
            ("wrong cell column_span", |t| t.cells[0].column_span = 2),
            ("wrong cell row_span", |t| t.cells[0].row_span = 2),
        ];
        for (label, mutate) in cases {
            let mut mutated = valid.clone();
            mutate(&mut mutated);
            assert!(check(&mutated).is_err(), "{label} must fail readback");
        }
    }

    #[test]
    fn verify_saved_table_rejects_mismatched_fields() {
        let expected = build_from_source(
            MINIMAL_TWO_LAYER,
            "Dwgs.User",
            10_000_000,
            20_000_000,
            Units::Mm,
        )
        .expect("table builds");
        let uuid = "11111111-1111-4111-8111-111111111111";
        let valid = format!(
            "(kicad_pcb\n{})\n",
            format_table_sexp(&expected, uuid, "\t")
        );
        assert!(verify_saved_table(&valid, uuid, &expected).is_ok());

        let replace_nth = |text: &str, needle: &str, replacement: &str, nth: usize| {
            let mut start = 0;
            for i in 0..=nth {
                let offset = text[start..].find(needle).expect("needle present");
                let pos = start + offset;
                if i == nth {
                    let mut out = String::with_capacity(text.len());
                    out.push_str(&text[..pos]);
                    out.push_str(replacement);
                    out.push_str(&text[pos + needle.len()..]);
                    return out;
                }
                start = pos + needle.len();
            }
            unreachable!()
        };

        let col_w0 = mm_text(i64::from(expected.column_widths_nm[0]));
        let col_w0_bad = mm_text(i64::from(expected.column_widths_nm[0] + 1_000_000));
        let row_h0 = mm_text(i64::from(expected.row_heights_nm[0]));
        let row_h0_bad = mm_text(i64::from(expected.row_heights_nm[0] + 1_000_000));
        let last_cell = valid.rfind("(table_cell ").expect("last cell");
        let truncated = format!("{}\t\t)\n\t)\n)\n", &valid[..last_cell]);

        let cases = [
            (
                "wrong column_count",
                valid.replacen("(column_count 7)", "(column_count 6)", 1),
            ),
            (
                "wrong table layer",
                replace_nth(&valid, "(layer \"Dwgs.User\")", "(layer \"F.Cu\")", 0),
            ),
            (
                "wrong column_widths",
                valid.replacen(
                    &format!("(column_widths {col_w0}"),
                    &format!("(column_widths {col_w0_bad}"),
                    1,
                ),
            ),
            (
                "wrong row_heights",
                valid.replacen(
                    &format!("(row_heights {row_h0}"),
                    &format!("(row_heights {row_h0_bad}"),
                    1,
                ),
            ),
            ("truncated cells", truncated),
            (
                "wrong cell text",
                valid.replacen("(table_cell \"Layer Name\"", "(table_cell \"Wrong\"", 1),
            ),
            (
                "wrong cell layer",
                replace_nth(&valid, "(layer \"Dwgs.User\")", "(layer \"F.Cu\")", 1),
            ),
            (
                "wrong cell start",
                valid.replacen("(start 10 20)", "(start 11 20)", 1),
            ),
            (
                "wrong cell end",
                valid.replacen(
                    &format!("(end {} 24)", mm_text(expected.cells[0].bottom_right_nm.0)),
                    &format!(
                        "(end {} 24)",
                        mm_text(expected.cells[0].bottom_right_nm.0 + 1_000_000)
                    ),
                    1,
                ),
            ),
            (
                "wrong root tag",
                valid.replacen("(kicad_pcb", "(not_a_board", 1),
            ),
            (
                "wrong cell column_span",
                valid.replacen("(span 1 1)", "(span 2 1)", 1),
            ),
            (
                "wrong cell row_span",
                valid.replacen("(span 1 1)", "(span 1 2)", 1),
            ),
        ];
        for (label, mutated) in cases {
            assert!(
                verify_saved_table(&mutated, uuid, &expected).is_err(),
                "{label} must fail readback"
            );
        }
    }

    #[test]
    fn board_thickness_validation_rejects_invalid_and_defaults_when_absent() {
        for bad in ["-10000000000000", "0", "NaN", "3000", "\"bad\""] {
            let board =
                MINIMAL_TWO_LAYER.replacen("(thickness 1.6)", &format!("(thickness {bad})"), 1);
            let err = match build_from_source(&board, "Dwgs.User", 0, 0, Units::Mm) {
                Err(err) => err,
                Ok(_) => panic!("thickness {bad} must fail"),
            };
            assert!(
                matches!(err, BuildError::Malformed(_)),
                "thickness {bad}: {err:?}"
            );
        }

        let no_thickness =
            MINIMAL_TWO_LAYER.replacen("\t(general\n\t\t(thickness 1.6)\n\t)\n", "", 1);
        let table =
            build_from_source(&no_thickness, "Dwgs.User", 0, 0, Units::Mm).expect("table builds");
        let rows = table_rows(&table);
        assert_eq!(rows[5][0], "Dielectric 1");
        assert_eq!(rows[5][3], "1.51 mm");
    }

    #[test]
    fn verify_saved_table_rejects_non_finite_coordinates_and_widths() {
        let expected =
            build_from_source(MINIMAL_TWO_LAYER, "Dwgs.User", 0, 0, Units::Mm).expect("builds");
        let uuid = "11111111-1111-4111-8111-111111111111";
        let valid = format!(
            "(kicad_pcb\n{})\n",
            format_table_sexp(&expected, uuid, "\t")
        );
        assert!(verify_saved_table(&valid, uuid, &expected).is_ok());

        let col_w0 = mm_text(i64::from(expected.column_widths_nm[0]));
        for (label, mutated) in [
            (
                "start NaN x",
                valid.replacen("(start 0 0)", "(start NaN 0)", 1),
            ),
            (
                "start NaN y",
                valid.replacen("(start 0 0)", "(start 0 NaN)", 1),
            ),
            (
                "column_widths NaN",
                valid.replacen(&format!("(column_widths {col_w0}"), "(column_widths NaN", 1),
            ),
        ] {
            assert!(
                verify_saved_table(&mutated, uuid, &expected).is_err(),
                "{label} must fail readback"
            );
        }
    }
}
