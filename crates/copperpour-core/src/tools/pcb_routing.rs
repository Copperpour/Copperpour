//! `pcb_routing` toolset — traces, vias, copper pours, nets, netclasses, and diff pairs.
//!
//! Routing operations use the KiCAD IPC API; `add_net`, `create_netclass`, and
//! `add_copper_pour` use S-expression file manipulation.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source::{self, BoardSource};
use crate::tools::{
    get_path, invalid_arg, opt_f64, opt_positive_f64, opt_str, require_f64, require_str,
    with_board_ipc_classified, with_bound_board_ipc_classified, BoardBinding, ToolContext, ToolDef,
};
use anyhow::Context;
use copperpour_ipc::types::IpcTraceModify;
use copperpour_sexp::writer::{apply_edits, write_atomic_if_unchanged, SexpEdit};
use prost::Message;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use super::cli;

macro_rules! ipc {
    ($ctx:expr, $args:expr, |$c:ident| $body:expr) => {
        ipc!($ctx, $args, |$c, _| $body)
    };
    // The closure also receives the document KiCad resolved for the board.
    ($ctx:expr, $args:expr, |$c:ident, $doc:pat_param| $body:expr) => {{
        let requested_board = get_path($args, "board")?;
        match with_bound_board_ipc_classified($ctx, &requested_board, move |$c, $doc| $body).await?
        {
            Ok(BoardBinding::Bound(v)) => v,
            Ok(BoardBinding::Unserved { absence, message }) => {
                return Ok(crate::tools::ipc_unserved_result(absence, &message))
            }
            Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
        }
    }};
}

// ─── Tool definitions ─────────────────────────────────────────────────────────

macro_rules! zone_refill_remedy {
    (steps) => {
        "refill them (refill_zones, or run_drc with refill_zones and sync_live_board) before judging DRC"
    };
    (routing $($description:literal)?) => {
        concat!(
            $($description, " ",)?
            "This tool does not refill zones. If the board has copper zones, ",
            zone_refill_remedy!(steps),
            "."
        )
    };
}

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "add_net",
            "Idempotently add a net to the top-level net table of a pre-KiCad-10 board \
             (S-expression insert, no KiCAD IPC required). An existing name returns its \
             observed ID without writing. Fails on a KiCad 10 board, which has no net \
             table — there, name the net on copper (route_trace, add_via, add_copper_pour) \
             instead.",
            json!({
                "type": "object",
                "properties": {
                    "board":    { "type": "string" },
                    "net_name": { "type": "string" }
                },
                "required": ["board", "net_name"]
            }),
            |args, ctx| async move { handle_add_net(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "route_trace",
            zone_refill_remedy!(routing
                "Route a trace segment between two points on a copper layer via KiCad IPC."
            ),
            json!({
                "type": "object",
                "properties": {
                    "board":    { "type": "string" },
                    "net_name": { "type": "string" },
                    "layer":    { "type": "string", "description": "Copper layer: F.Cu, B.Cu or In1.Cu..In30.Cu" },
                    "x1": { "type": "number" }, "y1": { "type": "number" },
                    "x2": { "type": "number" }, "y2": { "type": "number" },
                    "width": { "type": "number", "exclusiveMinimum": 0, "default": 0.25 }
                },
                "required": ["board", "net_name", "layer", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_route_trace(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "route_pad_to_pad",
            zone_refill_remedy!(routing
                "Route a direct trace between two pads of named components (L-bend routing) via KiCad IPC."
            ),
            json!({
                "type": "object",
                "properties": {
                    "board":       { "type": "string" },
                    "net_name":    { "type": "string" },
                    "ref1":        { "type": "string", "description": "First component reference" },
                    "pad1":        { "type": "string", "description": "First pad number" },
                    "ref2":        { "type": "string", "description": "Second component reference" },
                    "pad2":        { "type": "string", "description": "Second pad number" },
                    "layer":       { "type": "string", "description": "Copper layer: F.Cu, B.Cu or In1.Cu..In30.Cu", "default": "F.Cu" },
                    "width":       { "type": "number", "exclusiveMinimum": 0, "default": 0.25 }
                },
                "required": ["board", "net_name", "ref1", "pad1", "ref2", "pad2"]
            }),
            |args, ctx| async move { handle_route_pad_to_pad(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "add_via",
            zone_refill_remedy!(routing
                "Add a through-hole via at a given position and assign it to a net via KiCad IPC. \
                 The via is read back and the response reports the net KiCad actually stored. A via \
                 that lands on copper of another net can be stored on that net instead; when that \
                 happens the via is removed again and the call fails with plan_blocked naming the \
                 net KiCad chose, rather than leaving an unrequested short on the board."
            ),
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "net_name":  { "type": "string" },
                    "x":         { "type": "number" },
                    "y":         { "type": "number" },
                    "drill":     { "type": "number", "description": "Positive drill diameter in mm, smaller than pad_size after nanometre rounding", "exclusiveMinimum": 0, "default": 0.4 },
                    "pad_size":  { "type": "number", "description": "Positive via pad diameter in mm, larger than drill after nanometre rounding", "exclusiveMinimum": 0, "default": 0.8 }
                },
                "required": ["board", "net_name", "x", "y"]
            }),
            |args, ctx| async move { handle_add_via(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "plan_specctra_ses_import",
            "Validate a Freerouting Specctra SES against its revision-bound Copperpour manifest and the exact live KiCad board. Returns every track and via that would be created; never mutates or saves the board.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Open source .kicad_pcb used for the DSN export" },
                    "ses_path": { "type": "string", "description": "Freerouting .ses result" },
                    "manifest_path": { "type": "string", "description": "Copperpour reverse manifest written with the DSN" }
                },
                "required": ["board", "ses_path", "manifest_path"]
            }),
            |args, ctx| async move { handle_plan_specctra_ses_import(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "apply_specctra_ses",
            "Apply a fully validated Freerouting SES to the exact live KiCad board as one undo transaction, without saving over the source. Creates a new candidate .kicad_pcb, proves IPC read-back counts, and runs KiCad DRC on it under the source project's netclasses and custom rules before committing. When the candidate DRC reports that schematic parity did not run, drc.schematic_parity_violations is null, drc.schematic_parity_diagnostic says why when known, and drc.clean is false. It never creates, changes, deletes or refills a copper zone: when the board has zones, zone_refill.required is true, and the DRC ran on the fills as exported; refill them afterwards (refill_zones, or run_drc with refill_zones and sync_live_board).",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Open source .kicad_pcb used for the DSN export" },
                    "ses_path": { "type": "string", "description": "Freerouting .ses result" },
                    "manifest_path": { "type": "string", "description": "Copperpour reverse manifest written with the DSN" },
                    "candidate_output_path": { "type": "string", "description": "New .kicad_pcb path. Existing files are never replaced." },
                    "skip_creepage": { "type": "boolean", "default": false, "description": "Run the candidate DRC without the project's creepage constraints (KiCad checks creepage single-threaded over every net pair: minutes to hours on a large board). Every other rule still applies; drc.creepage_skipped says whether constraints were left out. For iterations only: run the full DRC before manufacturing." }
                },
                "required": ["board", "ses_path", "manifest_path", "candidate_output_path"]
            }),
            |args, ctx| async move { handle_apply_specctra_ses(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "add_copper_pour",
            "Alias of pcb_board's add_zone, kept for compatibility: identical arguments, \
             defaults and behaviour. Adds a copper fill zone polygon on a layer/net, trying \
             KiCAD IPC first and falling back to an S-expression file insert (with a warning) \
             only when no live KiCAD answers.",
            crate::tools::pcb_board::zone_schema(),
            |args, ctx| async move { handle_add_copper_pour(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "delete_trace",
            zone_refill_remedy!(routing
                "Delete a trace segment identified by its UUID via KiCad IPC. Refuses UUIDs \
                 that are not observed trace segments on the requested board, then verifies \
                 the segment is absent before reporting success. Returns the observed preimage \
                 and postcondition."
            ),
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "uuid":  { "type": "string", "description": "UUID of the track segment to delete" }
                },
                "required": ["board", "uuid"]
            }),
            |args, ctx| async move { handle_delete_trace(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "query_traces",
            "List trace segments on the board, optionally filtered by net and/or layer. \
             Each result includes the track's UUID, which delete_trace takes.",
            json!({
                "type": "object",
                "properties": {
                    "board":    { "type": "string" },
                    "net_name": { "type": "string", "description": "Filter by net (optional)" },
                    "layer":    { "type": "string", "description": "Filter by layer (optional)" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_query_traces(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "query_vias",
            "List the vias on the live board, optionally filtered by net. Each result carries \
             the via's UUID (which delete_via and move_via take), its position in millimetres, \
             net, drill and pad diameters, via type and drilled layer span, all read from KiCad.",
            json!({
                "type": "object",
                "properties": {
                    "board":    { "type": "string" },
                    "net_name": { "type": "string", "description": "Filter by net (optional); \"\" lists vias with no net" }
                },
                "required": ["board"],
                "additionalProperties": false
            }),
            |args, ctx| async move { handle_query_vias(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "delete_via",
            "Delete one via identified by its UUID via KiCAD IPC. Refuses UUIDs that are not \
             observed vias on the requested board, then verifies the via is absent before \
             reporting success. Returns the observed preimage.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "uuid":  { "type": "string", "description": "UUID of the via, from query_vias" }
                },
                "required": ["board", "uuid"],
                "additionalProperties": false
            }),
            |args, ctx| async move { handle_delete_via(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "move_via",
            "Move one via, identified by its UUID, to a new position via KiCAD IPC, keeping its \
             net, drill, size and layers. The result is read back. A via moved onto copper of \
             another net can be stored on that net; when that happens it is moved back and the \
             call fails with plan_blocked naming the net KiCad chose.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "uuid":  { "type": "string", "description": "UUID of the via, from query_vias" },
                    "x":     { "type": "number", "description": "New X position in millimetres" },
                    "y":     { "type": "number", "description": "New Y position in millimetres" }
                },
                "required": ["board", "uuid", "x", "y"],
                "additionalProperties": false
            }),
            |args, ctx| async move { handle_move_via(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "get_nets_list",
            "Return all nets defined on the PCB via KiCAD IPC.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_nets_list(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "modify_trace",
            zone_refill_remedy!(routing
                "Change a trace segment in place, keeping its UUID, in one KiCad undo step. \
                 Refuses, leaving the board unchanged, when the UUID is not a trace segment \
                 or the board has no such net or copper layer."
            ),
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "uuid":      { "type": "string" },
                    "net_name":  { "type": "string" },
                    "layer":     { "type": "string", "description": "Copper layer: F.Cu, B.Cu or In1.Cu..In30.Cu" },
                    "x1": { "type": "number" }, "y1": { "type": "number" },
                    "x2": { "type": "number" }, "y2": { "type": "number" },
                    "width":     { "type": "number", "exclusiveMinimum": 0, "default": 0.25 }
                },
                "required": ["board", "uuid", "net_name", "layer", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_modify_trace(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "create_netclass",
            "Create or update a netclass in the project's design rules. Writes \
             net_settings in the sibling .kicad_pro (where KiCad keeps netclasses \
             since v7); the board file is never touched. Requires the project file \
             to exist. Refuses while KiCad holds the board or the project (its \
             ~<project>.kicad_pro.lck), because pcbnew and Eeschema rewrite the project \
             file from their own copy when they save. An update changes only \
             the settings you name. Writes nothing when the class would end up \
             with a track width of zero or less, a negative clearance, or a via \
             drill not smaller than its via diameter, counting the values it \
             keeps, takes by default or inherits from the Default. To see what a \
             class holds, call get_netclasses rather than this tool: naming a class \
             that does not exist here creates it with the defaults, so a call meant \
             as a look writes one instead — and its result is nearly \
             indistinguishable from a read of an existing class. The class \
             named 'Default' is special: it is written complete, because KiCad \
             replaces its own default with it and backfills every other class \
             from it. Calling this on an existing, incomplete 'Default' \
             repairs it in place without touching values already set; it \
             refuses instead when a value it keeps is one of the impossible sizes \
             above.",
            json!({
                "type": "object",
                "properties": {
                    "board":        { "type": "string", "description": "Path to .kicad_pcb file; the sibling .kicad_pro is edited" },
                    "name":         { "type": "string", "description": "Netclass name (e.g. 'Power')" },
                    "clearance":    { "type": "number", "description": "Clearance in mm", "default": 0.2 },
                    "trace_width":  { "type": "number", "description": "Default trace width in mm", "default": 0.25 },
                    "via_drill":    { "type": "number", "description": "Via drill diameter in mm", "default": 0.4 },
                    "via_diameter": { "type": "number", "description": "Via pad diameter in mm", "default": 0.8 },
                    "diff_pair_width":   { "type": "number", "exclusiveMinimum": 0, "description": "Differential-pair width in mm; unset, the Default's applies" },
                    "diff_pair_gap":     { "type": "number", "exclusiveMinimum": 0, "description": "Differential-pair gap in mm; unset, the Default's applies" },
                    "diff_pair_via_gap": { "type": "number", "exclusiveMinimum": 0, "description": "Differential-pair via gap in mm; a named class never inherits the Default's" }
                },
                "required": ["board", "name"]
            }),
            |args, ctx| async move { handle_create_netclass(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "get_netclasses",
            "Read every netclass in the project's design rules, with its settings, \
             its netclass_patterns and the board nets those patterns match. The \
             answer is mixed-source and says so in 'sources': definitions and \
             patterns always come from the sibling .kicad_pro, while the board nets \
             come from the board KiCad holds open where it can and from the saved \
             board file otherwise ('board_source' selects that); KiCad need not be \
             running. Call before create_netclass to see what a class holds — an \
             update changes only the values you name, and this is the only way to \
             see the rest. A net can match several classes: KiCad takes each \
             property from the highest-priority class that sets it (lower number = \
             higher priority) and falls back to Default. Settings are reported \
             resolved, with 'inherits' naming the ones a class takes from the \
             Default rather than setting itself; 'missing_fields' on the \
             Default names settings nothing can resolve. KiCad never fills a \
             class's diff_pair_via_gap from the Default, so one without its own \
             reports null. 'orphan_patterns' \
             lists patterns naming a class that does not exist; \
              'unmatched_patterns' lists patterns whose class exists but which \
              fit no net on the board read. If the board nets are unavailable, \
              the match sources say so and 'unmatched_patterns' is null.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file; the sibling .kicad_pro is read" },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_netclasses(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
        tool!(
            "assign_net_to_class",
            "Assign a net to an existing netclass, as a netclass_patterns entry in \
             the sibling .kicad_pro. The class must already exist (create_netclass). \
             Reassigning moves the net's entry to the new class. Refuses while KiCad \
             holds the board or the project (its ~<project>.kicad_pro.lck), because \
             pcbnew and Eeschema rewrite the project file from their own copy when \
             they save.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string", "description": "Path to .kicad_pcb file; the sibling .kicad_pro is edited" },
                    "net_name":  { "type": "string", "description": "Net name to assign" },
                    "netclass":  { "type": "string", "description": "Netclass name to assign the net to" }
                },
                "required": ["board", "net_name", "netclass"]
            }),
            |args, ctx| async move { handle_assign_net_to_class(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "delete_netclass",
            "Delete a netclass, or one netclass_patterns entry, from the sibling \
             .kicad_pro, as Board Setup does. With name, the class goes and every \
             pattern that named it names Default instead; Default cannot be \
             deleted. With pattern, the entry with exactly that text goes. \
             Schematic netclass labels are left alone: run_erc reports one still \
             naming a deleted class as undefined_netclass. Refuses while KiCad \
             holds the board or the project (its ~<project>.kicad_pro.lck), \
             because pcbnew and Eeschema rewrite the project file from their own \
             copy when they save.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string", "description": "Path to .kicad_pcb file; the sibling .kicad_pro is edited" },
                    "name":      { "type": "string", "description": "Netclass to delete. Give name or pattern" },
                    "pattern":   { "type": "string", "description": "netclass_patterns entry to delete, by its exact text. Give name or pattern" },
                    "netclass":  { "type": "string", "description": "With pattern: the class whose entry goes, where several classes hold that text" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_delete_netclass(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "route_differential_pair",
            zone_refill_remedy!(routing
                "Route a differential pair (two parallel traces with a specified gap)."
            ),
            json!({
                "type": "object",
                "properties": {
                    "board":    { "type": "string" },
                    "net_pos":  { "type": "string", "description": "Positive net name" },
                    "net_neg":  { "type": "string", "description": "Negative net name" },
                    "layer":    { "type": "string", "description": "Copper layer: F.Cu, B.Cu or In1.Cu..In30.Cu", "default": "F.Cu" },
                    "x1": { "type": "number" }, "y1": { "type": "number" },
                    "x2": { "type": "number" }, "y2": { "type": "number" },
                    "width": { "type": "number", "exclusiveMinimum": 0, "default": 0.1 },
                    "gap":   { "type": "number", "exclusiveMinimum": 0, "description": "Gap between pair traces in mm", "default": 0.1 }
                },
                "required": ["board", "net_pos", "net_neg", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_route_diff_pair(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        super::pad_nets::tool(),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_add_net(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let content = std::fs::read_to_string(&board_path)?;
    let tree = copperpour_sexp::parse_sexp(&content)?;

    if board_is_kicad_10(&tree) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: "legacy_top_level_net_table".to_string(),
                kicad_version: Some("10".to_string()),
            },
            format!(
                "Cannot add net '{net_name}' to this board: it is in the KiCad 10 format, which has \
             no top-level net table. A net exists only by being named on an item — \
             (net \"{net_name}\") on a pad, segment, via or zone — so there is nothing for a \
             file-level insert to add, and appending a net node would report success while \
             KiCad discarded it on load. Create the net by naming it on copper instead: \
             route_trace / add_via / add_copper_pour take a net_name, as does assigning a pad \
             in KiCad. get_nets_list reads the live net list over IPC."
            ),
        ));
    }

    // Pre-KiCad-10: the top-level table is real, so an insert is meaningful.
    // The next id is one past the highest in use — not the number of "(net "
    // occurrences in the file, which counted every reference on every pad,
    // segment and zone and so collided with existing ids almost immediately.
    let declarations = tree
        .children()
        .into_iter()
        .flatten()
        .filter(|node| node.head() == Some("net"));
    let mut highest_id = 0_i64;
    for declaration in declarations {
        let Some(id) =
            copperpour_sexp::net::net_id(declaration).and_then(|value| value.parse::<i64>().ok())
        else {
            continue;
        };
        highest_id = highest_id.max(id);
        if copperpour_sexp::net::net_name(declaration) == Some(net_name.as_str()) {
            return Ok(CallToolResult::json(&json!({
                "net_id": id,
                "net_name": net_name,
                "created": false
            })));
        }
    }
    let net_id = highest_id.checked_add(1).context("net ID overflow")?;
    let escaped_name = net_name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    // Insert before the last closing paren
    let close_pos = content.rfind(')').unwrap_or(content.len());
    let prefix = if content[..close_pos].ends_with(eol) {
        ""
    } else {
        eol
    };
    let net_sexp = format!("{prefix}\t(net {net_id} \"{escaped_name}\"){eol}");
    let new_content = apply_edits(content.clone(), vec![SexpEdit::insert(close_pos, net_sexp)]);
    write_atomic_if_unchanged(&board_path, &content, &new_content)?;

    Ok(CallToolResult::json(
        &json!({ "net_id": net_id, "net_name": net_name, "created": true }),
    ))
}

/// Whether a board is in the KiCad 10 format, where nets are implicit.
///
/// The detection (shape first, version fallback) moved to
/// [`copperpour_sexp::net::names_nets_in_place`] so the write side (#192) shares
/// it; this wrapper keeps the call sites readable.
fn board_is_kicad_10(tree: &copperpour_sexp::SexpNode) -> bool {
    copperpour_sexp::net::names_nets_in_place(tree)
}

/// Validate caller-selected routing state on the exact board that will be written.
/// Domain refusals are values, so the IPC wrapper cannot misclassify them as transport errors.
fn routing_preflight(
    client: &copperpour_ipc::client::KiCadIpcClient,
    document: &copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
    layer: Option<&str>,
    nets: &[(&str, &str)],
) -> anyhow::Result<Option<CallToolResult>> {
    if let Some(layer) = layer {
        let id = copperpour_ipc::builders::try_layer_from_name(layer)? as i32;
        let enabled = client.get_layers_in(document.clone())?;
        if enabled.is_empty() {
            return Err(copperpour_ipc::PreflightRefusal::check_failed(
                "KiCad returned an empty enabled-layer set for the requested board",
            )
            .into());
        }
        if !enabled.iter().any(|enabled| enabled.id == id) {
            let copper: Vec<_> = enabled
                .iter()
                .filter(|enabled| copperpour_sexp::layers::is_copper_name(&enabled.name))
                .map(|enabled| enabled.name.as_str())
                .collect();
            return Ok(Some(invalid_arg(
                "layer",
                &format!(
                    "the board has no copper layer '{layer}'; it has {}. The board is unchanged.",
                    copper.join(", ")
                ),
            )));
        }
    }
    let available = client
        .get_nets_required_in(document.clone())
        .map_err(|error| {
            let refusal = copperpour_ipc::PreflightRefusal::check_incomplete(
                "Could not read the live nets before routing",
                &error,
            );
            error.context(refusal)
        })?;
    for &(field, name) in nets {
        if !available.iter().any(|net| net.name == name) {
            return Ok(Some(invalid_arg(
                field,
                &format!("the board has no net '{name}'. The board is unchanged."),
            )));
        }
    }
    Ok(None)
}

// Track dimensions must remain positive after the conversion used by IPC builders.
fn routing_dimension(
    args: &serde_json::Value,
    field: &str,
    default: f64,
) -> Result<f64, CallToolResult> {
    let value = opt_positive_f64(args, field)?.unwrap_or(default);
    if copperpour_ipc::builders::mm_to_nm(value) <= 0 {
        return Err(invalid_arg(
            field,
            "must be greater than 0 mm once rounded to the nanometre",
        ));
    }
    Ok(value)
}

fn routing_zone_refill() -> serde_json::Value {
    // Unlike Specctra import, an ordinary routing call has no zone inventory.
    json!({ "remedy": zone_refill_remedy!(routing) })
}

async fn handle_route_trace(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match super::pcb_board::copper_layer_arg(args, None) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.25) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let net_ipc = net_name.clone();
    let layer_ipc = layer.clone();
    let routed = ipc!(ctx, args, |c, document| {
        if let Some(refusal) =
            routing_preflight(c, &document, Some(&layer_ipc), &[("net_name", &net_ipc)])?
        {
            return Ok(Err(refusal));
        }
        c.add_tracks_in(document, &net_ipc, &layer_ipc, width, &[(x1, y1, x2, y2)])?;
        Ok(Ok(()))
    });
    if let Err(refusal) = routed {
        return Ok(refusal);
    }
    Ok(CallToolResult::json(&json!({
        "net": net_name, "layer": layer, "width": width,
        "from": { "x": x1, "y": y1 }, "to": { "x": x2, "y": y2 },
        "zone_refill": routing_zone_refill()
    })))
}

async fn handle_route_pad_to_pad(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let ref1 = match require_str(args, "ref1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pad1 = match require_str(args, "pad1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let ref2 = match require_str(args, "ref2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pad2 = match require_str(args, "pad2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match super::pcb_board::copper_layer_arg(args, Some("F.Cu")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.25) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    // Both pads come from the board open in KiCad, the one the tracks are
    // written to. The saved file lags any unsaved move, including
    // move_component's own, and routing to it left a dangling track (#700).
    let (net_ipc, layer_ipc) = (net_name.clone(), layer.clone());
    let ends = [(ref1.clone(), pad1.clone()), (ref2.clone(), pad2.clone())];
    let routed = ipc!(ctx, args, |c, document| {
        if let Some(refusal) =
            routing_preflight(c, &document, Some(&layer_ipc), &[("net_name", &net_ipc)])?
        {
            return Ok(Err(refusal));
        }
        let [(ref1, pad1), (ref2, pad2)] = &ends;
        let (x1, y1) = match get_live_pad(c, &document, ref1, pad1, "ref1", "pad1")? {
            Ok(at) => at,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let (x2, y2) = match get_live_pad(c, &document, ref2, pad2, "ref2", "pad2")? {
            Ok(at) => at,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let segments: &[_] = if (x1 - x2).abs() < 0.01 || (y1 - y2).abs() < 0.01 {
            // Already axis-aligned: single segment
            &[(x1, y1, x2, y2)]
        } else {
            // L-bend: horizontal then vertical
            &[(x1, y1, x2, y1), (x2, y1, x2, y2)]
        };
        c.add_tracks_in(document, &net_ipc, &layer_ipc, width, segments)?;
        Ok(Ok(((x1, y1), (x2, y2))))
    });
    let ((x1, y1), (x2, y2)) = match routed {
        Ok(ends) => ends,
        Err(refusal) => return Ok(refusal),
    };

    Ok(CallToolResult::json(&json!({
        "routed": true,
        "net": net_name, "layer": layer, "width": width,
        "from": { "ref": ref1, "pad": pad1, "x": x1, "y": y1 },
        "to":   { "ref": ref2, "pad": pad2, "x": x2, "y": y2 },
        "source": "ipc",
        "zone_refill": routing_zone_refill()
    })))
}

fn stale_routing_target(target: String, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target,
            reason: message.clone(),
        },
        message,
    )
}

fn invalid_routing_endpoint(field: &str, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: message.clone(),
        },
        message,
    )
}

/// A pad's board position on the live board, or the tool error naming what
/// is missing from it.
fn get_live_pad(
    c: &copperpour_ipc::client::KiCadIpcClient,
    document: &copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
    reference: &str,
    pad: &str,
    ref_field: &str,
    pad_field: &str,
) -> anyhow::Result<Result<(f64, f64), CallToolResult>> {
    let Some(pads) = c.get_footprint_pads_in(document.clone(), reference)? else {
        return Ok(Err(invalid_routing_endpoint(
            ref_field,
            format!("Footprint '{reference}' not found on the board open in KiCad"),
        )));
    };
    Ok(pads
        .iter()
        .find(|p| p.number == pad)
        .map(|p| (p.x, p.y))
        .ok_or_else(|| {
            invalid_routing_endpoint(pad_field, format!("Pad '{pad}' not found on '{reference}'"))
        }))
}

async fn handle_add_via(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    // Defaults apply only to omitted fields; null and malformed present values
    // must not silently become a different via geometry.
    let mut dimensions = [0.4, 0.8];
    for (field, value) in ["drill", "pad_size"].into_iter().zip(&mut dimensions) {
        if args.get(field).is_some() {
            *value = match require_f64(args, field) {
                Ok(value) => value,
                Err(refusal) => return Ok(refusal),
            };
        }
        if copperpour_ipc::builders::distance(*value).value_nm <= 0 {
            return Ok(invalid_arg(
                field,
                "must be greater than zero after rounding to nanometres",
            ));
        }
    }
    let [drill, pad_size] = dimensions;
    // KiCad compares integer diameters: distinct mm values can round equal.
    if copperpour_ipc::builders::distance(drill).value_nm
        >= copperpour_ipc::builders::distance(pad_size).value_nm
    {
        return Ok(invalid_arg(
            "drill",
            "must be smaller than pad_size after rounding to nanometres",
        ));
    }

    let net_ipc = net_name.clone();
    let placement = ipc!(ctx, args, |c, document| {
        if let Some(refusal) = routing_preflight(c, &document, None, &[("net_name", &net_ipc)])? {
            return Ok(Err(refusal));
        }
        c.add_via_verified_in(document, &net_ipc, x, y, drill, pad_size)
            .map(Ok)
    });
    let placement = match placement {
        Ok(placement) => placement,
        Err(refusal) => return Ok(refusal),
    };
    match placement {
        copperpour_ipc::IpcViaPlacement::Placed(via) => Ok(CallToolResult::json(&json!({
            "uuid": via.uuid,
            "net": via.net_name,
            "x": via.position.x,
            "y": via.position.y,
            "drill": via.drill_mm,
            "pad_size": via.pad_size_mm,
            "source": "ipc_readback",
            "zone_refill": routing_zone_refill()
        }))),
        copperpour_ipc::IpcViaPlacement::NetMismatch {
            requested_net,
            stored,
            removed: true,
        } => Ok(via_net_mismatch_result(
            "add_via",
            &requested_net,
            &stored,
            "The via was removed again; the board holds no via from this call.",
        )),
        copperpour_ipc::IpcViaPlacement::NetMismatch {
            requested_net,
            stored,
            removed: false,
        } => Ok(crate::tools::ipc_uncertain_result(&format!(
            "KiCad stored the new via {} at ({}, {}) on net '{}', not the requested '{}', and \
             removing it again could not be confirmed",
            stored.uuid, stored.position.x, stored.position.y, stored.net_name, requested_net
        ))),
    }
}

/// The refusal for a via KiCad put on a net other than the one requested.
///
/// KiCad gives a via the net of the copper it lands on, so a mismatch means
/// the requested position touches another net's pad or track. The board was
/// returned to its previous state before this is reported, which is what
/// makes `plan_blocked` (nothing applied) the honest kind.
fn via_net_mismatch_result(
    operation: &str,
    requested_net: &str,
    stored: &copperpour_ipc::IpcVia,
    restored: &str,
) -> CallToolResult {
    let reason = format!(
        "at ({}, {}) KiCad stored the via on net '{}', not '{}': the position touches copper of \
         that net",
        stored.position.x, stored.position.y, stored.net_name, requested_net
    );
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons: vec![reason.clone()],
        },
        format!("{operation} refused: {reason}. {restored} Choose a position clear of other nets' copper."),
    )
}

async fn handle_query_vias(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net = match &args["net_name"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(net) => Some(net.clone()),
        _ => return Ok(crate::tools::invalid_arg("net_name", "must be a string")),
    };
    let vias = ipc!(ctx, args, |c, document| c.get_vias_in(document));
    let vias: Vec<_> = vias
        .into_iter()
        .filter(|via| net.as_deref().is_none_or(|net| via.net_name == net))
        .map(|via| {
            json!({
                "uuid": via.uuid,
                "net": via.net_name,
                "x": via.position.x,
                "y": via.position.y,
                "drill": via.drill_mm,
                "pad_size": via.pad_size_mm,
                "via_type": via.via_type,
                "start_layer": via.start_layer,
                "end_layer": via.end_layer,
                "locked": via.locked
            })
        })
        .collect();
    Ok(CallToolResult::json(
        &json!({ "count": vias.len(), "vias": vias }),
    ))
}

async fn handle_delete_via(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let board_ipc = board.clone();
    let uuid_ipc = uuid.clone();
    let deleted = ipc!(ctx, args, |c| c.delete_via_verified(&board_ipc, &uuid_ipc));
    let Some(via) = deleted else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed via on the requested board".to_string(),
            },
            "The requested UUID is not a via on the requested board. No board item was deleted.",
        ));
    };
    Ok(CallToolResult::json(&json!({
        "deleted_uuid": via.uuid,
        "deleted_type": "via",
        "preimage": {
            "uuid": via.uuid,
            "net": via.net_name,
            "x": via.position.x,
            "y": via.position.y,
            "drill": via.drill_mm,
            "pad_size": via.pad_size_mm,
            "via_type": via.via_type
        },
        "postcondition": "absent_from_via_readback"
    })))
}

async fn handle_move_via(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let board_ipc = board.clone();
    let uuid_ipc = uuid.clone();
    let outcome = ipc!(ctx, args, |c| c
        .move_via_verified(&board_ipc, &uuid_ipc, x, y));
    match outcome {
        copperpour_ipc::IpcViaMove::NotFound => Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed via on the requested board".to_string(),
            },
            "The requested UUID is not a via on the requested board. Nothing was moved.",
        )),
        copperpour_ipc::IpcViaMove::Moved { before, after } => Ok(CallToolResult::json(&json!({
            "moved_uuid": after.uuid,
            "net": after.net_name,
            "from": { "x": before.position.x, "y": before.position.y },
            "to": { "x": after.position.x, "y": after.position.y },
            "source": "ipc_readback"
        }))),
        copperpour_ipc::IpcViaMove::NetChanged {
            before,
            moved,
            restored: true,
        } => Ok(via_net_mismatch_result(
            "move_via",
            &before.net_name,
            &moved,
            "The via was moved back to its previous position and net.",
        )),
        copperpour_ipc::IpcViaMove::NetChanged {
            before,
            moved,
            restored: false,
        } => Ok(crate::tools::ipc_uncertain_result(&format!(
            "KiCad stored via {} at ({}, {}) on net '{}' instead of '{}', and moving it back \
             could not be confirmed",
            moved.uuid, moved.position.x, moved.position.y, moved.net_name, before.net_name
        ))),
    }
}

fn extension_is(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

fn invalid_specctra_argument(name: &str, reason: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: name.to_string(),
            reason: reason.to_string(),
        },
        format!("Invalid '{name}': {reason}"),
    )
}

async fn read_specctra_inputs(
    args: &serde_json::Value,
) -> anyhow::Result<Result<(std::path::PathBuf, String, String), CallToolResult>> {
    let ses_path = get_path(args, "ses_path")?;
    let manifest_path = get_path(args, "manifest_path")?;
    if !extension_is(&ses_path, "ses") {
        return Ok(Err(invalid_specctra_argument(
            "ses_path",
            "must have the .ses extension",
        )));
    }
    if !manifest_path.is_file() {
        return Ok(Err(invalid_specctra_argument(
            "manifest_path",
            "must name an existing reverse-manifest JSON file",
        )));
    }
    let ses_source = tokio::fs::read_to_string(&ses_path).await?;
    let manifest_source = tokio::fs::read_to_string(&manifest_path).await?;
    Ok(Ok((ses_path, ses_source, manifest_source)))
}

async fn handle_plan_specctra_ses_import(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    if !extension_is(&board, "kicad_pcb") {
        return Ok(invalid_specctra_argument(
            "board",
            "must have the .kicad_pcb extension",
        ));
    }
    let (_ses_path, ses_source, manifest_source) = match read_specctra_inputs(args).await? {
        Ok(inputs) => inputs,
        Err(error) => return Ok(error),
    };
    let board = board
        .canonicalize()
        .with_context(|| format!("resolve board {}", board.display()))?;
    let board_for_ipc = board.clone();
    let result = with_board_ipc_classified(ctx, &board, move |client, document| {
        let before = client.save_document_to_string_in(document.clone())?;
        let plan = crate::specctra_ses::parse_import_plan(
            &board_for_ipc,
            &before,
            &manifest_source,
            &ses_source,
        )?;
        let after = client.save_document_to_string_in(document)?;
        if before != after {
            anyhow::bail!("KiCad board changed while the SES import was planned; retry from a stable editor revision");
        }
        Ok(plan)
    })
    .await?;
    match result {
        Ok(plan) => Ok(CallToolResult::json(&json!({
            "success": true,
            "method": "strict_dry_run",
            "board": board,
            "source_sha256": plan.source_sha256,
            "session_id": plan.session_id,
            "track_count": plan.tracks.len(),
            "arc_count": plan.arcs.len(),
            "via_count": plan.vias.len(),
            "preserved_locked_routing": {
                "tracks": plan.locked_track_count,
                "vias": plan.locked_via_count
            },
            "zone_refill": zone_refill(&plan.zones),
            "tracks": plan.tracks,
            "arcs": plan.arcs,
            "vias": plan.vias,
            "mutated": false
        }))),
        Err(failure) => {
            let reason = failure.message().to_string();
            Ok(CallToolResult::error_kind(
                ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                format!("Specctra SES import refused: {reason}"),
            ))
        }
    }
}

#[derive(Debug)]
struct ApplyEvidence {
    source_sha256: String,
    session_id: String,
    track_count: usize,
    arc_count: usize,
    via_count: usize,
    created_count: usize,
    preserved_locked_track_count: usize,
    preserved_locked_via_count: usize,
    drc_violations: usize,
    drc_errors: usize,
    drc_warnings: usize,
    drc_findings: Vec<cli::DrcViolation>,
    unconnected_items: usize,
    /// `None` when KiCad did not compare the candidate with a schematic.
    schematic_parity_violations: Option<usize>,
    schematic_parity_diagnostic: Option<String>,
    project_rules_applied: bool,
    creepage_skipped: bool,
    zones: Vec<crate::specctra::ManifestZoneCount>,
}

/// What an SES import says about the board's copper zones: it never touches
/// them, so their fills predate its routing. A declared consequence of the
/// import, derived from the manifest's zone inventory, not an observation of
/// the fills (#71, #430).
fn zone_refill(zones: &[crate::specctra::ManifestZoneCount]) -> serde_json::Value {
    let required = !zones.is_empty();
    json!({
        "required": required,
        "zones": zones,
        "remedy": required.then_some(
            concat!("the import does not refill zones: ", zone_refill_remedy!(steps))
        )
    })
}

fn created_route_item_ids(items: &[prost_types::Any]) -> anyhow::Result<Vec<String>> {
    use copperpour_ipc::gen::kiapi::board::types::{Arc, Track, Via};

    let mut ids = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let id = if item.type_url.ends_with("kiapi.board.types.Track") {
            Track::decode(item.value.as_slice())?.id
        } else if item.type_url.ends_with("kiapi.board.types.Arc") {
            Arc::decode(item.value.as_slice())?.id
        } else if item.type_url.ends_with("kiapi.board.types.Via") {
            Via::decode(item.value.as_slice())?.id
        } else {
            anyhow::bail!(
                "KiCad returned unexpected created item type '{}' at index {index}",
                item.type_url
            );
        }
        .with_context(|| format!("KiCad returned created route item {index} without a KIID"))?
        .value;
        if id.is_empty() {
            anyhow::bail!("KiCad returned created route item {index} with an empty KIID");
        }
        ids.push(id);
    }
    if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        anyhow::bail!("KiCad returned duplicate KIIDs for created route items");
    }
    Ok(ids)
}

async fn handle_apply_specctra_ses(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let candidate = get_path(args, "candidate_output_path")?;
    if !extension_is(&board, "kicad_pcb") {
        return Ok(invalid_specctra_argument(
            "board",
            "must have the .kicad_pcb extension",
        ));
    }
    if !extension_is(&candidate, "kicad_pcb") {
        return Ok(invalid_specctra_argument(
            "candidate_output_path",
            "must have the .kicad_pcb extension",
        ));
    }
    let skip_creepage = match args.get("skip_creepage") {
        None => false,
        Some(value) => match value.as_bool() {
            Some(skip) => skip,
            None => {
                return Ok(invalid_specctra_argument(
                    "skip_creepage",
                    "must be a boolean",
                ))
            }
        },
    };
    if candidate.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![candidate.display().to_string()],
            },
            format!(
                "Specctra import is non-destructive; candidate already exists: {}",
                candidate.display()
            ),
        ));
    }
    if let Some(parent) = candidate
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(parent).await?;
    }
    let (_ses_path, ses_source, manifest_source) = match read_specctra_inputs(args).await? {
        Ok(inputs) => inputs,
        Err(error) => return Ok(error),
    };
    let board = board
        .canonicalize()
        .with_context(|| format!("resolve board {}", board.display()))?;
    let board_for_ipc = board.clone();
    let candidate_for_ipc = candidate.clone();
    let cli_path = ctx.config.kicad_cli.clone();
    let runtime = tokio::runtime::Handle::current();

    let result = with_board_ipc_classified(ctx, &board, move |client, document| {
        let open_boards = client.get_open_board_paths()?;
        if open_boards.len() != 1 {
            anyhow::bail!(
                "atomic SES import requires exactly one PCB open in KiCad, got {} ({})",
                open_boards.len(),
                open_boards
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let before = client.save_document_to_string_in(document.clone())?;
        let plan = crate::specctra_ses::parse_import_plan(
            &board_for_ipc,
            &before,
            &manifest_source,
            &ses_source,
        )?;

        use copperpour_ipc::gen::kiapi::common::types::KiCadObjectType as ObjectType;
        let existing_tracks = client.get_items_in(document.clone(), ObjectType::KotPcbTrace)?;
        let existing_arcs = client.get_items_in(document.clone(), ObjectType::KotPcbArc)?;
        let existing_vias = client.get_items_in(document.clone(), ObjectType::KotPcbVia)?;
        if existing_tracks.len() != plan.locked_track_count
            || !existing_arcs.is_empty()
            || existing_vias.len() != plan.locked_via_count
        {
            anyhow::bail!(
                "live locked-routing inventory changed: manifest has {} track(s)/{} via(s), IPC read {} track(s)/{} arc(s)/{} via(s)",
                plan.locked_track_count,
                plan.locked_via_count,
                existing_tracks.len(),
                existing_arcs.len(),
                existing_vias.len()
            );
        }
        let net_codes = client
            .get_nets_in(document.clone())?
            .into_iter()
            .map(|net| (net.name, net.netcode))
            .collect::<BTreeMap<_, _>>();
        let mut items = Vec::with_capacity(plan.tracks.len() + plan.arcs.len() + plan.vias.len());
        for track in &plan.tracks {
            copperpour_ipc::builders::try_layer_from_name(&track.layer)?;
            let net_code = *net_codes
                .get(&track.net_name)
                .with_context(|| format!("live board has no net '{}'", track.net_name))?;
            let item = copperpour_ipc::builders::build_track(
                &track.net_name,
                net_code,
                &track.layer,
                track.width_mm,
                track.x1_mm,
                track.y1_mm,
                track.x2_mm,
                track.y2_mm,
            );
            items.push(copperpour_ipc::builders::pack_any(
                &item,
                "kiapi.board.types.Track",
            ));
        }
        for arc in &plan.arcs {
            copperpour_ipc::builders::try_layer_from_name(&arc.layer)?;
            let net_code = *net_codes
                .get(&arc.net_name)
                .with_context(|| format!("live board has no net '{}'", arc.net_name))?;
            let item = copperpour_ipc::builders::build_track_arc(
                &arc.net_name, net_code, &arc.layer, arc.width_mm,
                arc.start_x_mm, arc.start_y_mm, arc.mid_x_mm, arc.mid_y_mm,
                arc.end_x_mm, arc.end_y_mm,
            );
            items.push(copperpour_ipc::builders::pack_any(&item, "kiapi.board.types.Arc"));
        }
        for via in &plan.vias {
            let net_code = *net_codes
                .get(&via.net_name)
                .with_context(|| format!("live board has no net '{}'", via.net_name))?;
            let item = copperpour_ipc::builders::build_via(
                &via.net_name,
                net_code,
                via.x_mm,
                via.y_mm,
                via.drill_mm,
                via.size_mm,
            );
            items.push(copperpour_ipc::builders::pack_any(
                &item,
                "kiapi.board.types.Via",
            ));
        }
        let stable = client.save_document_to_string_in(document.clone())?;
        if stable != before {
            anyhow::bail!("KiCad board changed while route items were prepared; retry from a stable editor revision");
        }
        let expected_count = items.len();
        let created_ids = client.run_commit("Import Freerouting SES", |client| {
            let created = client.create_items_in_returning(document.clone(), items)?;
            if created.len() != expected_count {
                anyhow::bail!(
                    "KiCad returned {} created items for {} planned route primitives",
                    created.len(),
                    expected_count
                );
            }
            created_route_item_ids(&created)
        })?;

        // KiCad 10 publishes neither GetItems nor SaveDocumentToString changes
        // while a commit is open. End the single user-visible undo transaction,
        // then validate the exact live inventory and serialized candidate. If
        // any post-commit gate fails, delete only the KIIDs returned by
        // CreateItems in a compensating transaction and prove the original
        // serialized board was restored.
        let operation = (|| {
            let read_tracks = client.get_items_in(document.clone(), ObjectType::KotPcbTrace)?;
            let read_arcs = client.get_items_in(document.clone(), ObjectType::KotPcbArc)?;
            let read_vias = client.get_items_in(document.clone(), ObjectType::KotPcbVia)?;
            if read_tracks.len() != plan.locked_track_count + plan.tracks.len()
                || read_arcs.len() != plan.arcs.len()
                || read_vias.len() != plan.locked_via_count + plan.vias.len()
            {
                anyhow::bail!(
                    "post-commit IPC read-back mismatch: expected {} tracks/{} arcs/{} vias, read {} tracks/{} arcs/{} vias",
                    plan.locked_track_count + plan.tracks.len(),
                    plan.arcs.len(),
                    plan.locked_via_count + plan.vias.len(),
                    read_tracks.len(), read_arcs.len(), read_vias.len()
                );
            }
            let candidate_source = client.save_document_to_string_in(document.clone())?;
            copperpour_sexp::write_new_atomic(&candidate_for_ipc, &candidate_source)
                .with_context(|| format!("create candidate {}", candidate_for_ipc.display()))?;
            // Under the source project's netclasses and custom rules: on its
            // own, the candidate would be checked against KiCad's defaults (#312).
            let (drc, project_rules_applied) = runtime.block_on(cli::run_drc_as_project(
                &cli_path,
                &candidate_for_ipc,
                &board_for_ipc,
                skip_creepage,
            ))?;
            let drc_errors = drc.all().filter(|v| v.severity == "error").count();
            let drc_warnings = drc.all().filter(|v| v.severity == "warning").count();
            let mut drc_findings: Vec<cli::DrcViolation> = drc.all().cloned().collect();
            drc_findings.sort_by(|a, b| {
                super::drc::drc_severity_rank(&b.severity)
                    .cmp(&super::drc::drc_severity_rank(&a.severity))
            });
            Ok(ApplyEvidence {
                source_sha256: plan.source_sha256.clone(),
                session_id: plan.session_id.clone(),
                track_count: plan.tracks.len(),
                arc_count: plan.arcs.len(),
                via_count: plan.vias.len(),
                created_count: created_ids.len(),
                preserved_locked_track_count: plan.locked_track_count,
                preserved_locked_via_count: plan.locked_via_count,
                drc_violations: drc.violations.len(),
                drc_errors,
                drc_warnings,
                drc_findings,
                unconnected_items: drc.unconnected_items.as_ref().map_or(0, Vec::len),
                schematic_parity_violations: drc.schematic_parity.as_ref().map(Vec::len),
                schematic_parity_diagnostic: drc.schematic_parity_diagnostic,
                project_rules_applied,
                creepage_skipped: drc.creepage_skipped,
                zones: plan.zones.clone(),
            })
        })();
        match operation {
            Ok(evidence) => Ok(Ok(evidence)),
            Err(error) => {
                let rollback = client.run_commit("Rollback failed Freerouting SES import", |client| {
                    client.delete_items_in(document.clone(), created_ids.clone())
                });
                if let Err(rollback_error) = rollback {
                    let reason = format!(
                        "SES import failed ({error:#}); compensating deletion also failed ({rollback_error:#})"
                    );
                    let typed = copperpour_ipc::IpcFailure::from_error(rollback_error);
                    if matches!(typed, copperpour_ipc::IpcFailure::ItemRejected { .. }) {
                        let mut recovery = crate::tools::ipc_recovery::for_ipc_outcome_unknown(&reason);
                        // This describes the cleanup commit, not the already-published import.
                        recovery.evidence["compensating_deletion"] =
                            crate::tools::ipc_recovery::for_ipc_failure(&typed).evidence;
                        return Ok(Err(crate::tools::ipc_uncertain_result_with_recovery(&reason, recovery)));
                    }
                    anyhow::bail!(reason);
                }
                let restored = client.save_document_to_string_in(document.clone())?;
                if restored != before {
                    anyhow::bail!(
                        "SES import failed ({error}); compensating deletion completed but the live board did not return to its exact pre-import serialization"
                    );
                }
                if candidate_for_ipc.exists() {
                    std::fs::remove_file(&candidate_for_ipc).with_context(|| {
                        format!(
                            "SES import failed ({error}); also failed to remove candidate {}",
                            candidate_for_ipc.display()
                        )
                    })?;
                }
                Err(error)
            }
        }
    })
    .await?;

    match result {
        Ok(Ok(evidence)) => {
            const DRC_FINDINGS_LIMIT: usize = 50;
            let bounded = super::BoundedList::new(&evidence.drc_findings, DRC_FINDINGS_LIMIT);
            Ok(CallToolResult::json(&json!({
                "success": true,
                "method": "strict_atomic_kicad_ipc_import",
                "board": board,
                "candidate_output_path": candidate,
                "source_overwritten": false,
                "undo_description": "Import Freerouting SES",
                "source_sha256": evidence.source_sha256,
                "session_id": evidence.session_id,
                "track_count": evidence.track_count,
                "arc_count": evidence.arc_count,
                "via_count": evidence.via_count,
                "created_count": evidence.created_count,
                "preserved_locked_routing": {
                    "tracks": evidence.preserved_locked_track_count,
                    "vias": evidence.preserved_locked_via_count
                },
                "ipc_readback": "exact_count_match",
                "drc": {
                    "clean": evidence.drc_errors == 0
                        && evidence.unconnected_items == 0
                        && evidence.schematic_parity_violations == Some(0),
                    "errors": evidence.drc_errors,
                    "warnings": evidence.drc_warnings,
                    "violations": evidence.drc_violations,
                    "unconnected_items": evidence.unconnected_items,
                    "schematic_parity_violations": evidence.schematic_parity_violations,
                    "schematic_parity_diagnostic": evidence.schematic_parity_diagnostic,
                    "shown": bounded.shown,
                    "truncated": bounded.truncated,
                    "findings": bounded
                        .items
                        .iter()
                        .map(super::drc::drc_finding_json)
                        .collect::<Vec<_>>(),
                    "project_rules_applied": evidence.project_rules_applied,
                    "creepage_skipped": evidence.creepage_skipped
                },
                "zone_refill": zone_refill(&evidence.zones)
            })))
        }
        Ok(Err(result)) => Ok(result),
        Err(failure @ copperpour_ipc::IpcFailure::ItemRejected { .. }) => {
            Ok(crate::tools::ipc_failure_result(failure))
        }
        Err(failure) => {
            let reason = failure.message().to_string();
            Ok(CallToolResult::error_kind(
                ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                format!("Specctra SES import refused or rolled back: {reason}"),
            ))
        }
    }
}

/// `add_copper_pour` is an alias of `add_zone`; both build the same zone
/// through [`crate::tools::pcb_board::add_zone_impl`]. They were two
/// near-identical copies that had already drifted (different `min_width`
/// defaults, and the #192 net-lookup bug had to be fixed twice).
async fn handle_add_copper_pour(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    crate::tools::pcb_board::add_zone_impl(args, ctx).await
}

async fn handle_delete_trace(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let board_ipc = board.clone();
    let uuid_ipc = uuid.clone();
    let deleted = match with_bound_board_ipc_classified(ctx, &board, move |client, _| {
        client.delete_trace_segment_verified(&board_ipc, &uuid_ipc)
    })
    .await?
    {
        Ok(BoardBinding::Bound(deleted)) => deleted,
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_handler_error(absence, message));
        }
        Err(error) => return Ok(crate::tools::ipc_failure_result(error)),
    };

    let Some(trace) = deleted else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed trace segment on the requested board"
                    .to_string(),
            },
            "The requested UUID is not a trace segment on the requested board. No board item was deleted.",
        ));
    };

    Ok(CallToolResult::json(&json!({
        "deleted_uuid": trace.uuid,
        "deleted_type": "trace_segment",
        "preimage": {
            "uuid": trace.uuid,
            "net": trace.net_name,
            "layer": trace.layer,
            "width": trace.width,
            "from": { "x": trace.start.x, "y": trace.start.y },
            "to": { "x": trace.end.x, "y": trace.end.y }
        },
        "postcondition": "absent_from_trace_readback",
        "zone_refill": routing_zone_refill()
    })))
}

#[cfg(test)]
pub(super) const EXPECTED_ROUTING_REFILL_REMEDY: &str =
    "This tool does not refill zones. If the board has copper zones, refill them \
     (refill_zones, or run_drc with refill_zones and sync_live_board) before judging DRC.";

#[cfg(test)]
mod delete_trace_tests {
    use super::*;
    use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
    use copperpour_ipc::gen::kiapi;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn non_trace_and_missing_uuids_refuse_before_delete_items() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        let original = b"(kicad_pcb (version 20260206))";
        std::fs::write(&board, original).unwrap();
        let delete_count = Arc::new(Mutex::new(0usize));
        let delete_count_in_mock = delete_count.clone();
        let server = spawn_kicad_holding_board(&board, move |command| {
            if command.type_url.ends_with("GetItems") {
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: vec![],
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if command.type_url.ends_with("DeleteItems") {
                *delete_count_in_mock.lock().unwrap() += 1;
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::DeleteItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        deleted_items: vec![],
                    },
                    "kiapi.common.commands.DeleteItemsResponse",
                ));
            }
            None
        });

        let ctx = ctx_talking_to(server.address().to_string());
        for uuid in ["via-1", "zone-1", "graphic-1", "footprint-1", "missing-1"] {
            let result = handle_delete_trace(
                &json!({ "board": board.to_string_lossy(), "uuid": uuid }),
                &ctx,
            )
            .await
            .unwrap();

            assert!(result.is_error, "{uuid} unexpectedly succeeded");
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("stale_target"),
                "wrong error for {uuid}"
            );
        }
        assert_eq!(*delete_count.lock().unwrap(), 0);
        assert_eq!(std::fs::read(&board).unwrap(), original);
    }

    async fn served_delete_trace(
        readback_status: kiapi::common::types::ItemRequestStatus,
        uuid: &str,
    ) -> (serde_json::Value, bool) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        let original = include_bytes!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");
        std::fs::write(&board, original).unwrap();
        let deleted = Arc::new(Mutex::new(false));
        let deleted_in_mock = deleted.clone();
        let mut track =
            copperpour_ipc::builders::build_track("GND", 7, "F.Cu", 0.4, 1.0, 2.0, 3.0, 4.0);
        track.id = Some(kiapi::common::types::Kiid {
            value: "segment-1".to_string(),
        });
        let packed_track = copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track");
        let server = spawn_kicad_holding_board(&board, move |command| {
            if command.type_url.ends_with("GetItems") {
                let items = if *deleted_in_mock.lock().unwrap() {
                    vec![]
                } else {
                    vec![packed_track.clone()]
                };
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: if *deleted_in_mock.lock().unwrap() {
                            readback_status as i32
                        } else {
                            kiapi::common::types::ItemRequestStatus::IrsOk as i32
                        },
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if command.type_url.ends_with("DeleteItems") {
                *deleted_in_mock.lock().unwrap() = true;
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::DeleteItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        deleted_items: vec![],
                    },
                    "kiapi.common.commands.DeleteItemsResponse",
                ));
            }
            None
        });

        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let result = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "delete_trace", "arguments": { "board": board, "uuid": uuid } },
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(*deleted.lock().unwrap(), uuid == "segment-1");
        assert_eq!(std::fs::read(&board).unwrap(), original.as_slice());
        let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        (body, result["isError"].as_bool().unwrap())
    }

    #[tokio::test]
    async fn success_reports_the_observed_trace_and_verified_postcondition() {
        let (body, is_error) =
            served_delete_trace(kiapi::common::types::ItemRequestStatus::IrsOk, "segment-1").await;
        assert!(!is_error, "{body}");
        assert_eq!(
            body,
            json!({
                "deleted_uuid": "segment-1",
                "deleted_type": "trace_segment",
                "preimage": {
                    "uuid": "segment-1", "net": "GND", "layer": "F.Cu", "width": 0.4,
                    "from": { "x": 1.0, "y": 2.0 }, "to": { "x": 3.0, "y": 4.0 }
                },
                "postcondition": "absent_from_trace_readback",
                "zone_refill": { "remedy": EXPECTED_ROUTING_REFILL_REMEDY }
            })
        );
    }

    #[tokio::test]
    async fn absent_trace_refuses_without_refill_guidance() {
        let (body, is_error) =
            served_delete_trace(kiapi::common::types::ItemRequestStatus::IrsOk, "missing").await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "stale_target");
        assert!(body.get("zone_refill").is_none(), "{body}");
    }

    #[tokio::test]
    async fn accepted_delete_with_failed_readback_is_uncertain() {
        let (body, is_error) = served_delete_trace(
            kiapi::common::types::ItemRequestStatus::IrsDocumentNotFound,
            "segment-1",
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
        assert!(body.get("zone_refill").is_none(), "{body}");
        assert_eq!(body["recovery"]["mutation_outcome"], "unknown");
        assert_eq!(body["recovery"]["retry_safe"], false);
        let text = body["error"]["reason"].as_str().unwrap();
        assert!(
            text.contains("segment-1") && text.contains("target.kicad_pcb"),
            "{text}"
        );
    }
}

#[cfg(test)]
mod via_tests {
    use super::*;
    use crate::tools::pcb_board::board_mock::{
        ctx_talking_to, spawn_kicad_holding_items, ItemStore,
    };
    use copperpour_ipc::gen::kiapi;
    use std::sync::{Arc, Mutex};

    fn board_file(dir: &tempfile::TempDir) -> std::path::PathBuf {
        let board = dir.path().join("target.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20260206))").unwrap();
        board
    }

    fn via(kiid: &str, net: &str, x: f64, y: f64) -> prost_types::Any {
        let mut via = copperpour_ipc::builders::build_via(net, 1, x, y, 0.3, 0.6);
        via.id = Some(kiapi::common::types::Kiid {
            value: kiid.to_string(),
        });
        copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via")
    }

    fn via_of(item: &prost_types::Any) -> kiapi::board::types::Via {
        kiapi::board::types::Via::decode(item.value.as_slice()).unwrap()
    }

    /// KiCad's re-netting on commit: a via anywhere right of x = 10 lands on
    /// an LED data trace and is stored on that net.
    fn led_trace_right_of_ten(item: &mut prost_types::Any) {
        if !copperpour_ipc::builders::any_is(item, "kiapi.board.types.Via") {
            return;
        }
        let mut via = via_of(item);
        if via.position.unwrap_or_default().x_nm > 10_000_000 {
            via.net = Some(copperpour_ipc::builders::net("LED_D1", 2));
            *item = copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via");
        }
    }

    fn body(result: &CallToolResult) -> serde_json::Value {
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap_or_else(|_| json!(text))
            }
            other => panic!("expected text result, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn add_via_reports_the_net_kicad_stored() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let server = spawn_kicad_holding_items(
            &board,
            vec!["", "GND", "LED_D1"],
            store.clone(),
            led_trace_right_of_ten,
            |_, _| None,
        );

        let result = handle_add_via(
            &json!({ "board": board.to_string_lossy(), "net_name": "GND", "x": 1.0, "y": 2.0 }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let body = body(&result);
        assert_eq!(body["net"], json!("GND"));
        assert_eq!(body["uuid"], json!("created-1"));
        assert_eq!(body["source"], json!("ipc_readback"));
        assert_eq!(store.lock().unwrap().items.len(), 1);
    }

    #[tokio::test]
    async fn add_via_with_matching_net_at_wrong_position_is_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let server = spawn_kicad_holding_items(
            &board,
            vec!["", "GND"],
            store.clone(),
            |item| {
                let mut settled = via_of(item);
                settled.position = Some(copperpour_ipc::builders::vec2(3.0, 4.0));
                *item = copperpour_ipc::builders::pack_any(&settled, "kiapi.board.types.Via");
            },
            |_, _| None,
        );
        let result = handle_add_via(
            &json!({ "board": board, "net_name": "GND", "x": 1.0, "y": 2.0 }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();
        let body = body(&result);
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("created-1") && reason.contains("unexpected via position"),
            "{body}"
        );
        let held = store.lock().unwrap();
        assert_eq!((held.creates, held.deletes), (1, 0));
    }

    #[tokio::test]
    async fn add_via_refuses_and_removes_a_via_kicad_put_on_another_net() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let server = spawn_kicad_holding_items(
            &board,
            vec!["", "GND", "LED_D1"],
            store.clone(),
            led_trace_right_of_ten,
            |_, _| None,
        );

        let result = handle_add_via(
            &json!({ "board": board.to_string_lossy(), "net_name": "GND", "x": 132.8, "y": 41.0 }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();

        assert!(
            result.is_error,
            "a via stored on LED_D1 must not report GND"
        );
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("plan_blocked")
        );
        assert!(body(&result).to_string().contains("LED_D1"));
        let held = store.lock().unwrap();
        assert!(held.items.is_empty(), "the mis-netted via must be removed");
        assert_eq!((held.creates, held.deletes), (1, 1));
    }

    #[tokio::test]
    async fn query_vias_reads_every_via_and_filters_by_net() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![via("v-1", "GND", 1.0, 2.0), via("v-2", "VBUS", 3.0, 4.0)],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(&board, vec![], store, |_| {}, |_, _| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let all = handle_query_vias(&json!({ "board": board.to_string_lossy() }), &ctx)
            .await
            .unwrap();
        assert_eq!(body(&all)["count"], json!(2));

        let gnd = handle_query_vias(
            &json!({ "board": board.to_string_lossy(), "net_name": "GND" }),
            &ctx,
        )
        .await
        .unwrap();
        let gnd = body(&gnd);
        assert_eq!(gnd["count"], json!(1));
        assert_eq!(gnd["vias"][0]["uuid"], json!("v-1"));
        assert_eq!(gnd["vias"][0]["drill"], json!(0.3));
        assert_eq!(gnd["vias"][0]["pad_size"], json!(0.6));
        assert_eq!(gnd["vias"][0]["via_type"], json!("through"));
    }

    #[tokio::test]
    async fn delete_via_refuses_uuids_that_are_not_vias_before_deleting() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let mut track =
            copperpour_ipc::builders::build_track("GND", 1, "F.Cu", 0.2, 0.0, 0.0, 1.0, 0.0);
        track.id = Some(kiapi::common::types::Kiid {
            value: "track-1".to_string(),
        });
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![copperpour_ipc::builders::pack_any(
                &track,
                "kiapi.board.types.Track",
            )],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);

        for uuid in ["track-1", "missing-1"] {
            let result = handle_delete_via(
                &json!({ "board": board.to_string_lossy(), "uuid": uuid }),
                &ctx_talking_to(server.address().to_string()),
            )
            .await
            .unwrap();
            assert!(result.is_error, "{uuid} unexpectedly succeeded");
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("stale_target")
            );
        }
        let held = store.lock().unwrap();
        assert_eq!(held.deletes, 0);
        assert_eq!(held.items.len(), 1);
    }

    #[tokio::test]
    async fn delete_via_reports_the_preimage_after_proving_the_via_gone() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![via("v-1", "GND", 1.0, 2.0)],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);

        let result = handle_delete_via(
            &json!({ "board": board.to_string_lossy(), "uuid": "v-1" }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let body = body(&result);
        assert_eq!(body["deleted_type"], json!("via"));
        assert_eq!(body["preimage"]["net"], json!("GND"));
        assert_eq!(body["postcondition"], json!("absent_from_via_readback"));
        assert!(store.lock().unwrap().items.is_empty());
    }

    #[tokio::test]
    async fn wrong_type_via_inventory_refuses_before_delete() {
        use kiapi::common::{commands, types::ItemRequestStatus};
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let original = std::fs::read(&board).unwrap();
        let target = via("target-via", "GND", 1.0, 2.0);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![target],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            |_| {},
            |command, held| {
                command.type_url.ends_with("GetItems").then(|| {
                    copperpour_ipc::builders::pack_any(
                        &commands::GetItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            items: held.items.clone(),
                            ..Default::default()
                        },
                        "kiapi.common.commands.UnrelatedResponse",
                    )
                })
            },
        );
        let result = handle_delete_via(
            &json!({"board": board, "uuid": "target-via"}),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();
        let body = body(&result);
        assert_eq!(body["recovery"]["cause"], "preflight_refusal", "{body}");
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
        assert_eq!(store.lock().unwrap().deletes, 0);
        assert_eq!(std::fs::read(&board).unwrap(), original);
    }

    #[tokio::test]
    async fn wrong_type_via_inventory_does_not_prove_deletion() {
        use kiapi::common::{commands, types::ItemRequestStatus};
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![via("target-via", "GND", 1.0, 2.0)],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            |_| {},
            |command, held| {
                (command.type_url.ends_with("GetItems") && held.deletes > 0).then(|| {
                    copperpour_ipc::builders::pack_any(
                        &commands::GetItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            ..Default::default()
                        },
                        "kiapi.common.commands.UnrelatedResponse",
                    )
                })
            },
        );
        let result = handle_delete_via(
            &json!({"board": board, "uuid": "target-via"}),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();
        let body = body(&result);
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("target-via") && reason.contains("target.kicad_pcb"),
            "{body}"
        );
        assert_eq!(store.lock().unwrap().deletes, 1);
    }

    #[tokio::test]
    async fn move_via_moves_a_via_and_reads_back_its_position() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![via("v-1", "GND", 1.0, 2.0)],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            led_trace_right_of_ten,
            |_, _| None,
        );

        let result = handle_move_via(
            &json!({ "board": board.to_string_lossy(), "uuid": "v-1", "x": 5.0, "y": 6.0 }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let body = body(&result);
        assert_eq!(body["to"], json!({ "x": 5.0, "y": 6.0 }));
        assert_eq!(body["net"], json!("GND"));
        let held = via_of(&store.lock().unwrap().items[0]);
        assert_eq!(
            held.position,
            Some(copperpour_ipc::builders::vec2(5.0, 6.0))
        );
    }

    #[tokio::test]
    async fn moved_via_at_destination_without_net_is_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![via("v-1", "GND", 1.0, 2.0)],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            |item| {
                let mut settled = via_of(item);
                settled.net = None;
                *item = copperpour_ipc::builders::pack_any(&settled, "kiapi.board.types.Via");
            },
            |_, _| None,
        );
        let result = handle_move_via(
            &json!({ "board": board, "uuid": "v-1", "x": 5.0, "y": 6.0 }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();
        let body = body(&result);
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("v-1") && reason.contains("no via net"),
            "{body}"
        );
        assert_eq!(store.lock().unwrap().updates, 1);
    }

    #[tokio::test]
    async fn move_via_moves_back_a_via_kicad_put_on_another_net() {
        let dir = tempfile::tempdir().unwrap();
        let board = board_file(&dir);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![via("v-1", "GND", 1.0, 2.0)],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            led_trace_right_of_ten,
            |_, _| None,
        );

        let result = handle_move_via(
            &json!({ "board": board.to_string_lossy(), "uuid": "v-1", "x": 132.8, "y": 41.0 }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();

        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("plan_blocked")
        );
        let held = store.lock().unwrap();
        assert_eq!(held.updates, 2, "the move and the move back");
        let via = via_of(&held.items[0]);
        assert_eq!(via.position, Some(copperpour_ipc::builders::vec2(1.0, 2.0)));
        assert_eq!(via.net.unwrap().name, "GND");
    }
}

async fn handle_query_traces(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net = args["net_name"].as_str().map(String::from);
    let layer = args["layer"].as_str().map(String::from);

    let tracks = ipc!(ctx, args, |c| {
        c.get_tracks(net.as_deref(), layer.as_deref())
    });

    let items: Vec<serde_json::Value> = tracks
        .iter()
        .map(|t| {
            json!({
                "uuid": t.uuid,
                "net": t.net_name, "layer": t.layer, "width": t.width,
                "x1": t.start.x, "y1": t.start.y,
                "x2": t.end.x,   "y2": t.end.y
            })
        })
        .collect();

    Ok(CallToolResult::json(
        &json!({ "count": items.len(), "traces": items }),
    ))
}

async fn handle_get_nets_list(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let nets = match with_bound_board_ipc_classified(ctx, &board_path, |client, document| {
        client.get_nets_in(document)
    })
    .await?
    {
        Ok(BoardBinding::Bound(nets)) => nets,
        Err(copperpour_ipc::IpcFailure::Target { error, .. }) => {
            return Ok(crate::tools::ipc_target_error_result(&error));
        }
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message))
        }
        Err(copperpour_ipc::IpcFailure::Uncertain(message)) => {
            return Ok(crate::tools::ipc_uncertain_result(&message))
        }
        Err(copperpour_ipc::IpcFailure::Recovered(message)) => {
            return Ok(crate::tools::ipc_recovered_result(&message))
        }
        Err(failure) => {
            let recovery = crate::tools::ipc_recovery::for_ipc_failure(&failure);
            let message = format!(
                "Could not read the live net list for '{}': {}. No saved-file or empty-list substitute was used.",
                board_path.display(),
                failure.message()
            );
            return Ok(CallToolResult::error_kind_with_recovery(
                ToolErrorKind::EditorUnavailable {
                    editor: "pcb".to_string(),
                    reason: message.clone(),
                },
                message,
                recovery,
            ));
        }
    };
    let items: Vec<serde_json::Value> = nets
        .iter()
        .map(|n| json!({ "name": n.name, "netcode": n.netcode }))
        .collect();
    Ok(CallToolResult::json(
        &json!({ "count": items.len(), "nets": items }),
    ))
}

async fn handle_modify_trace(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match super::pcb_board::copper_layer_arg(args, None) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.25) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let board = get_path(args, "board")?;
    let (uuid_ipc, net_ipc, layer_ipc) = (uuid.clone(), net_name.clone(), layer.clone());
    let outcome = match with_bound_board_ipc_classified(ctx, &board, move |client, document| {
        let edit = copperpour_ipc::types::IpcTrackEdit {
            net_name: &net_ipc,
            layer: &layer_ipc,
            width,
            start: copperpour_ipc::types::IpcVector2 { x: x1, y: y1 },
            end: copperpour_ipc::types::IpcVector2 { x: x2, y: y2 },
        };
        client.modify_trace_segment_verified(document, &uuid_ipc, &edit)
    })
    .await?
    {
        Ok(BoardBinding::Bound(outcome)) => outcome,
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_handler_error(absence, message));
        }
        Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
    };
    let unchanged = "The board is unchanged.";
    Ok(match outcome {
        IpcTraceModify::Modified => CallToolResult::json(&json!({
            "modified_uuid": uuid,
            "net": net_name, "layer": layer, "width": width,
            "from": { "x": x1, "y": y1 }, "to": { "x": x2, "y": y2 },
            "zone_refill": routing_zone_refill()
        })),
        IpcTraceModify::NotFound => CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed trace segment on the requested board"
                    .to_string(),
            },
            format!(
                "The requested UUID is not a trace segment on the requested board. {unchanged}"
            ),
        ),
        IpcTraceModify::LayerNotOnBoard { copper } => invalid_arg(
            "layer",
            &format!(
                "the board has no copper layer '{layer}'; it has {}. {unchanged}",
                copper.join(", ")
            ),
        ),
        IpcTraceModify::UnknownNet => invalid_arg(
            "net_name",
            &format!("the board has no net '{net_name}'. {unchanged}"),
        ),
        // A live edit, not a file one: the saved board was never touched.
        IpcTraceModify::Unproven(reason) => crate::tools::ipc_uncertain_result(&format!(
            "KiCad committed the modify_trace update, but {reason}"
        )),
    })
}

/// The sibling `<project>.kicad_pro`, which is where KiCad ≥ 7 keeps net
/// classes. The board file has no netclass container at all — the pre-#190
/// code inserted `(netclass …)` as a direct child of `(kicad_pcb`, a token
/// pcbnew's parser rejects, so the board no longer loaded.
fn project_settings_path(board_path: &std::path::Path) -> std::path::PathBuf {
    board_path.with_extension("kicad_pro")
}

/// Load the project JSON, refusing (rather than inventing a file KiCad never
/// reads) when it is absent.
///
/// Also returns the text read, which a write must still find on disk.
fn load_project_settings(
    board_path: &std::path::Path,
) -> anyhow::Result<Result<(std::path::PathBuf, String, serde_json::Value), CallToolResult>> {
    let pro = project_settings_path(board_path);
    if !pro.exists() {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&pro),
            format!(
                "No project file at {} — net classes live in the .kicad_pro since KiCad 7, \
             and a class written anywhere else is never read. Create the project \
             (KiCad: File > Save a Copy, or place the board inside a project) and retry.",
                pro.display()
            ),
        )));
    }
    let text = std::fs::read_to_string(&pro)?;
    let settings: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| anyhow::anyhow!("{} is not valid JSON: {e}", pro.display()))?;
    Ok(Ok((pro, text, settings)))
}

/// The netclass writers' guard. Saving the board in KiCad also rewrites the
/// project file from KiCad's own copy, so a netclass edit made here while it
/// holds the board is reported and then silently reverted (#791). Eeschema
/// rewrites it on save too and holds no board, so a project lock refuses as
/// well (#804). It runs before the read as well as the write: while KiCad
/// holds the project, the file can be older than what KiCad holds, so even an
/// answer that changes nothing would come from a stale copy.
async fn refuse_while_kicad_holds_the_project(
    ctx: &ToolContext,
    board_path: &std::path::Path,
) -> anyhow::Result<Option<CallToolResult>> {
    if let Some(refusal) =
        crate::tools::pcb_board::refuse_if_board_open_in_kicad(ctx, board_path, "netclass change")
            .await?
    {
        return Ok(Some(refusal));
    }
    Ok(crate::tools::pcb_board::refuse_if_project_locked_by_kicad(
        &project_settings_path(board_path),
        "netclass change",
    ))
}

/// The class every other class inherits from. `SetName` marks it on an exact
/// match (`netclass.h:96`), so casing matters.
const DEFAULT_CLASS_NAME: &str = "Default";

/// KiCad's own Default, field for field (`netclass.cpp:36-50`). Schematic
/// fields are mils, PCB fields mm.
///
/// A written Default replaces the one KiCad seeds rather than merging with it,
/// and nothing backfills it, so every key omitted here resolves from nothing.
/// Without `wire_width` that means no junction dots anywhere in the project,
/// silently (#326). See `docs/KICAD_NETCLASS_DEFAULTS.md`.
fn kicad_default_class() -> serde_json::Value {
    json!({
        // Ranks the Default last. A C++ int (`net_settings.cpp:69`), so not
        // widened past i32.
        "priority": i32::MAX,
        "schematic_color": "rgba(0, 0, 0, 0.000)",
        "pcb_color": "rgba(0, 0, 0, 0.000)",
        "tuning_profile": "",
        "wire_width": 6,
        "bus_width": 12,
        "line_style": 0,
        "clearance": 0.2,
        "track_width": 0.2,
        "via_diameter": 0.6,
        "via_drill": 0.3,
        "microvia_diameter": 0.3,
        "microvia_drill": 0.1,
        "diff_pair_width": 0.2,
        "diff_pair_gap": 0.25,
        "diff_pair_via_gap": 0.25
    })
}

async fn handle_create_netclass(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    // Held to the schema's bound on a direct call too, before the guard as
    // every argument error is: KiCad 10.0.6's loader takes zero or a negative
    // as given (`net_settings.cpp:44-51`).
    for arg in ["diff_pair_width", "diff_pair_gap", "diff_pair_via_gap"] {
        if let Err(refusal) = opt_positive_f64(args, arg) {
            return Ok(refusal);
        }
    }
    let name = match require_str(args, "name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if let Some(refusal) = refuse_while_kicad_holds_the_project(ctx, &board_path).await? {
        return Ok(refusal);
    }
    // Only the Default must be complete. Every other class may stay sparse.
    let is_default = name == DEFAULT_CLASS_NAME;

    let (pro, read, mut settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    let net_settings = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: top level is not a JSON object", pro.display()))?
        .entry("net_settings")
        .or_insert_with(
            || json!({ "classes": [], "meta": { "version": 5 }, "netclass_patterns": [] }),
        );
    let classes = net_settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: net_settings is not an object", pro.display()))?
        .entry("classes")
        .or_insert_with(|| json!([]));
    let classes = classes.as_array_mut().ok_or_else(|| {
        anyhow::anyhow!("{}: net_settings.classes is not an array", pro.display())
    })?;

    // KiCad keys classes by name; a second entry with the same name is
    // undefined in its dialog, so an existing class is updated in place.
    let mut changed = true;
    let mut backfilled: Vec<String> = Vec::new();
    let updated = if let Some(class) = classes.iter_mut().find(|c| c["name"] == json!(name)) {
        let before = class.clone();
        for (key, arg, _) in NETCLASS_FIELDS {
            if let Some(value) = opt_f64(args, arg) {
                class[key] = json!(value);
            }
        }
        // KiCad backfills from the Default, never into it, so a Default left
        // incomplete by an older Konnect can only be repaired here. Absent
        // keys only: overwriting one already set is #220.
        if is_default {
            let complete = kicad_default_class();
            let seeded = complete
                .as_object()
                .expect("kicad_default_class builds an object");
            let class = class.as_object_mut().ok_or_else(|| {
                anyhow::anyhow!("{}: netclass '{name}' is not an object", pro.display())
            })?;
            for (key, value) in seeded {
                if class.get(key).is_none_or(|v| v.is_null()) {
                    class.insert(key.clone(), value.clone());
                    backfilled.push(key.clone());
                }
            }
        }
        changed = *class != before;
        true
    } else if is_default {
        // A partial write here erases KiCad's values rather than falling back
        // to them, so start from the full set.
        let mut class = kicad_default_class();
        class["name"] = json!(name);
        for (key, arg, _) in NETCLASS_FIELDS {
            if let Some(value) = opt_f64(args, arg) {
                class[key] = json!(value);
            }
        }
        classes.push(class);
        false
    } else {
        // Sparse on purpose: a key omitted here resolves from the Default, so
        // writing the full set would sever that inheritance. -1 is what
        // KiCad's constructor gives every non-default class.
        let mut class = json!({ "name": name, "priority": -1 });
        for (key, arg, default) in NETCLASS_FIELDS {
            if let Some(value) = opt_f64(args, arg).or(default) {
                class[key] = json!(value);
            }
        }
        classes.push(class);
        false
    };
    // Report the class as it now stands rather than the arguments that came
    // in: on an update most of it was never named by the caller.
    let stored = classes
        .iter()
        .find(|c| c["name"] == json!(name))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(refusal) = refuse_impossible_dimensions(&stored, &effective_default(classes)) {
        return Ok(refusal);
    }
    // Naming no value at all leaves the class exactly as it was, and so does
    // passing the values it already holds. Saving anyway would rewrite the
    // whole project file — the serialiser re-emits the document rather than
    // patching it — for a call that decided nothing.
    if changed {
        if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
            &pro,
            "create_netclass",
            &read,
            &settings,
        )? {
            return Ok(refusal);
        }
    }

    let note = if backfilled.is_empty() {
        "Netclasses live in the project file; assign nets with assign_net_to_class. \
         KiCad reads the change on next project open."
            .to_string()
    } else {
        format!(
            "Repaired an incomplete Default netclass by adding {}. A Default missing \
             wire_width stops Eeschema placing junctions anywhere in the project; \
             reopen the project in KiCad to pick the change up. Netclasses live in the \
             project file; assign nets with assign_net_to_class.",
            backfilled.join(", ")
        )
    };
    Ok(CallToolResult::json(&json!({
        "created_netclass": name,
        "updated_existing": updated,
        "is_default": is_default,
        "clearance": stored["clearance"], "trace_width": stored["track_width"],
        "via_drill": stored["via_drill"], "via_diameter": stored["via_diameter"],
        "diff_pair_width": stored["diff_pair_width"], "diff_pair_gap": stored["diff_pair_gap"],
        "diff_pair_via_gap": stored["diff_pair_via_gap"],
        "file": pro.display().to_string(),
        "note": note
    })))
}

/// What a key a named class omits resolves to. A Default in the file is the
/// whole fallback, holes included; KiCad's seeded one applies only when the
/// file has none.
fn effective_default(classes: &[serde_json::Value]) -> serde_json::Value {
    classes
        .iter()
        .find(|c| c["name"] == json!(DEFAULT_CLASS_NAME))
        .cloned()
        .unwrap_or_else(kicad_default_class)
}

/// Refuses a class whose track, clearance or via size cannot be built, as it
/// would stand once written: the caller's values over those it keeps or takes
/// on creation, and for a key it omits, the Default's. The inherited value is
/// only read, never written into the class.
fn refuse_impossible_dimensions(
    class: &serde_json::Value,
    default: &serde_json::Value,
) -> Option<CallToolResult> {
    let resolved = |key: &str| class.get(key).unwrap_or(&default[key]).as_f64();
    if let Some(width) = resolved("track_width").filter(|w| *w <= 0.0) {
        return Some(invalid_arg(
            "trace_width",
            &format!(
                "the class would have a track width of {width} mm; it must be greater than zero"
            ),
        ));
    }
    if let Some(clearance) = resolved("clearance").filter(|c| *c < 0.0) {
        return Some(invalid_arg(
            "clearance",
            &format!("the class would have a clearance of {clearance} mm; it must not be negative"),
        ));
    }
    match (resolved("via_drill"), resolved("via_diameter")) {
        (Some(drill), Some(diameter)) if drill >= diameter => Some(invalid_arg(
            "via_drill",
            &format!(
                "the class would have a {drill} mm via drill in a {diameter} mm via; \
                 pass a smaller via_drill or a larger via_diameter"
            ),
        )),
        _ => None,
    }
}

/// KiCad's netclass patterns are wildcard expressions: `*` stands for any run
/// of characters including none, `?` for exactly one. A pattern carrying
/// neither is an exact name — which is the shape `assign_net_to_class` writes.
///
/// Iterative rather than recursive: a pattern is user data, and `*`-heavy input
/// makes the naive recursion blow the stack on names a real board can carry.
pub(crate) fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = name.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    // Where to resume if the current `*` turns out to have consumed too little.
    let (mut star, mut retry) = (None, 0usize);

    while t < txt.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star = Some(p);
            retry = t;
            p += 1;
        } else if let Some(s) = star {
            // Backtrack: let the last `*` swallow one more character.
            p = s + 1;
            retry += 1;
            t = retry;
        } else {
            return false;
        }
    }
    // Trailing `*`s may still match the empty rest.
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

/// The settings `create_netclass` writes and `get_netclasses` reports, as
/// (KiCad's key, this API's name, the value a *new* named class takes when the
/// caller says nothing). Reported per class so a caller can see what a class
/// holds before overwriting it — the gap that made #220 hard to review.
///
/// The defaults belong to creation only: folding them in before an update
/// turned "widen HV's track" into a silent reset of the clearance, drill and
/// via size the caller had tuned. The differential-pair settings have none, so
/// a new class leaves them unset and takes the Default's width and gap (#777).
///
/// A key absent from a named class means inheritance, not an unset value, so
/// these are reported resolved with `inherits` naming what came from the
/// Default (#326) — all but [`NOT_INHERITED`].
const NETCLASS_FIELDS: [(&str, &str, Option<f64>); 7] = [
    ("clearance", "clearance", Some(0.2)),
    ("track_width", "trace_width", Some(0.25)),
    ("via_drill", "via_drill", Some(0.4)),
    ("via_diameter", "via_diameter", Some(0.8)),
    ("diff_pair_width", "diff_pair_width", None),
    ("diff_pair_gap", "diff_pair_gap", None),
    ("diff_pair_via_gap", "diff_pair_via_gap", None),
];

/// Of the settings above, the one KiCad never fills from the Default:
/// `addMissingDefaults` has it commented out (`net_settings.cpp:1108-1114` in
/// KiCad 10.0.6), so a named class without its own has none.
const NOT_INHERITED: &str = "diff_pair_via_gap";

/// Every distinct net the saved board names, sorted.
///
/// Read with `collect_net_keys`, not `find_all("net")` — KiCad 10 writes no
/// top-level net table at all, so a direct-children scan finds zero nets on
/// every current board and every pattern would match nothing.
fn saved_net_names(board_path: &std::path::Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(board_path)
        .map_err(|e| format!("board could not be read ({e})"))?;
    let tree = copperpour_sexp::parse_sexp(&text)
        .map_err(|e| format!("board could not be parsed ({e})"))?;
    let mut names: Vec<String> = copperpour_sexp::net::collect_net_keys(&tree)
        .into_iter()
        .collect();
    names.sort();
    Ok(names)
}

async fn handle_get_netclasses(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let (pro, _, settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    let classes = settings["net_settings"]["classes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let patterns = settings["net_settings"]["netclass_patterns"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    // Only the board nets have two possible sources. Definitions and patterns
    // are project-file facts KiCad's IPC API has no complete equivalent for, so
    // they are read from `.kicad_pro` either way and reported as such.
    let observation =
        board_source::read_board(ctx, &board_path, source, "net list", |client, document| {
            client.get_nets_in(document)
        })
        .await?;
    let (net_names, nets_source, nets_note, evidence) = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Live(nets) => {
            // KiCad reports the unconnected pseudo-net as an empty name. It is
            // not a net a user has, and the saved-file reader drops it too.
            let mut names: Vec<String> = nets
                .into_iter()
                .map(|net| net.name)
                .filter(|name| !name.is_empty())
                .collect();
            names.sort();
            names.dedup();
            (
                names,
                board_source::FROM_IPC,
                "live board in KiCad, read over its IPC API; unsaved edits are included"
                    .to_string(),
                board_source::live_evidence(),
            )
        }
        board_source::BoardRead::Saved(why) => {
            let (names, source, note) = match saved_net_names(&board_path) {
                Ok(names) => (
                    names,
                    board_source::FROM_SAVED_BOARD,
                    format!("board file as last saved. {}", why.detail()),
                ),
                Err(reason) => (
                    Vec::new(),
                    board_source::FROM_UNAVAILABLE,
                    format!("{reason}; saved board nets unavailable. {}", why.detail()),
                ),
            };
            let mut evidence = why.evidence();
            if source == board_source::FROM_UNAVAILABLE {
                evidence["board_state"] = json!(source);
                evidence["detail"] = json!(note);
            }
            (names, source, note, evidence)
        }
    };
    // Without a readable board the nets are unknown, not absent: the patterns
    // below that fit none of them are reported as null rather than all of them.
    let nets_readable = nets_source != board_source::FROM_UNAVAILABLE;
    let match_source = if nets_readable {
        board_source::FROM_DERIVED
    } else {
        board_source::FROM_UNAVAILABLE
    };

    let seeded = kicad_default_class();
    let effective_default = effective_default(&classes);

    let mut out = Vec::new();
    for class in &classes {
        let name = class["name"].as_str().unwrap_or_default().to_string();
        // KiCad's own fallback class. Its clearance explains DRC results that
        // no explicit class accounts for, so it is reported, not filtered.
        let is_default = name == "Default";

        let mine: Vec<&serde_json::Value> = patterns
            .iter()
            .filter(|p| p["netclass"].as_str() == Some(name.as_str()))
            .collect();
        let pattern_strings: Vec<String> = mine
            .iter()
            .filter_map(|p| p["pattern"].as_str().map(String::from))
            .collect();

        let mut matched: Vec<String> = net_names
            .iter()
            .filter(|net| pattern_strings.iter().any(|pat| wildcard_matches(pat, net)))
            .cloned()
            .collect();
        matched.sort();
        matched.dedup();

        let mut entry = json!({
            "name": name,
            "is_default": is_default,
            "priority": class["priority"],
            "patterns": pattern_strings,
            "matched_nets": matched,
        });
        let mut inherits: Vec<&str> = Vec::new();
        for (key, api, _) in NETCLASS_FIELDS {
            let own = class.get(key).filter(|v| !v.is_null());
            entry[api] = match own {
                Some(value) => value.clone(),
                None if !is_default && key != NOT_INHERITED => {
                    let inherited = effective_default[key].clone();
                    if !inherited.is_null() {
                        inherits.push(api);
                    }
                    inherited
                }
                None => serde_json::Value::Null,
            };
        }
        entry["inherits"] = json!(inherits);

        // Nothing backfills the Default, so a key missing here is missing
        // project-wide — and KiCad reports none of it.
        if is_default {
            let missing: Vec<&str> = seeded
                .as_object()
                .expect("kicad_default_class builds an object")
                .keys()
                .filter(|key| class.get(*key).is_none_or(|v| v.is_null()))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                entry["note"] = json!(format!(
                    "Incomplete Default: KiCad resolves these from nothing. Repair with \
                     create_netclass(name=\"Default\")."
                ));
            }
            entry["missing_fields"] = json!(missing);
        }
        out.push(entry);
    }

    // A pattern naming a class that does not exist does nothing in KiCad, and
    // is invisible in its dialog. Surfacing it here is the whole point of a
    // read tool: it is the state assign_net_to_class refuses to create but a
    // hand-edited or third-party project file can still hold.
    let orphan_patterns: Vec<serde_json::Value> = patterns
        .iter()
        .filter(|p| {
            let target = p["netclass"].as_str().unwrap_or_default();
            !classes.iter().any(|c| c["name"] == json!(target))
        })
        .cloned()
        .collect();

    // A pattern whose class exists but fits no net on the board is just as
    // silent in KiCad: the class governs nothing, and the dialog shows the
    // pattern beside the others. It is the usual trace of a renamed net, a
    // pattern written for another board, or a glob that never fitted the
    // net's real name. Until now the caller had to subtract `matched_nets`
    // from `patterns` by hand, and a class with three patterns and five nets
    // does not even say which pattern is the idle one. Reported in the shape
    // of the file, like `orphan_patterns`; a pattern with no class is an
    // orphan, not unmatched, so each is listed once. Without a readable board
    // the answer is unknown, and the field says so with null rather than an
    // empty list that would claim every pattern matched.
    let unmatched_patterns: serde_json::Value = if nets_readable {
        json!(patterns
            .iter()
            .filter(|p| {
                let target = p["netclass"].as_str().unwrap_or_default();
                let class_exists = classes.iter().any(|c| c["name"] == json!(target));
                class_exists
                    && p["pattern"]
                        .as_str()
                        .is_some_and(|pat| !net_names.iter().any(|net| wildcard_matches(pat, net)))
            })
            .cloned()
            .collect::<Vec<_>>())
    } else {
        serde_json::Value::Null
    };

    // Netclass membership is many-to-many: KiCad forms an aggregate class per
    // net, taking each property from the highest-priority class that sets it,
    // with Default filling what is left. Naming one winning class per net
    // would be a fiction, so the mapping is reported as it is.
    let mut body = json!({
        "file": pro.display().to_string(),
        "count": out.len(),
        "netclasses": out,
        "nets_on_board": net_names.len(),
        "nets_source": nets_note,
        "orphan_patterns": orphan_patterns,
        "unmatched_patterns": unmatched_patterns,
        "note": "A net can match several classes; KiCad then takes each property from the \
                 highest-priority class that sets it and falls back to Default. Lower \
                 priority numbers rank higher.",
    });
    board_source::provenance(
        &mut body,
        json!({
            "definitions": board_source::FROM_PROJECT_FILE,
            "patterns": board_source::FROM_PROJECT_FILE,
            "board_nets": nets_source,
            "matched_nets": match_source,
            "unmatched_patterns": match_source,
        }),
        evidence,
    );
    Ok(CallToolResult::json(&body))
}

async fn handle_assign_net_to_class(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let netclass = match require_str(args, "netclass") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if let Some(refusal) = refuse_while_kicad_holds_the_project(ctx, &board_path).await? {
        return Ok(refusal);
    }

    let (pro, read, mut settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };

    // The class must exist — a pattern naming an unknown class silently does
    // nothing in KiCad, which is exactly the failure shape #190 removed.
    let net_settings = &settings["net_settings"];
    let classes = &net_settings["classes"];
    let known: Vec<&str> = classes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|class| class["name"].as_str())
        .collect();
    if !known.contains(&netclass.as_str()) {
        let message = format!(
            "Netclass '{}' not found in {} — available: {}. Create it with create_netclass.",
            netclass,
            pro.display(),
            if known.is_empty() {
                "(none)".to_string()
            } else {
                known.join(", ")
            }
        );
        use serde_json::Value::{Array, Null, Object};
        if matches!(
            (&settings, net_settings, classes),
            (Object(_), Object(_) | Null, Array(_) | Null)
        ) {
            return Ok(stale_routing_target(
                format!("netclass {netclass}"),
                message,
            ));
        }
        // With an unexpected project shape, an empty list does not prove the class is absent.
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::HandlerError {
                reason: message.clone(),
            },
            message,
        ));
    }

    // Membership is a netclass_patterns entry; the exact net name is a valid
    // pattern. One pattern maps to one class, so a re-assignment moves the
    // entry rather than adding a competing one.
    let patterns = settings["net_settings"]
        .as_object_mut()
        .expect("checked above")
        .entry("netclass_patterns")
        .or_insert_with(|| json!([]));
    let patterns = patterns.as_array_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "{}: net_settings.netclass_patterns is not an array",
            pro.display()
        )
    })?;

    let mut previous_class: Option<String> = None;
    if let Some(entry) = patterns
        .iter_mut()
        .find(|p| p["pattern"] == json!(net_name))
    {
        if entry["netclass"] == json!(netclass) {
            return Ok(CallToolResult::json(&json!({
                "already_assigned": true,
                "net_name": net_name,
                "netclass": netclass,
                "file": pro.display().to_string()
            })));
        }
        previous_class = entry["netclass"].as_str().map(String::from);
        entry["netclass"] = json!(netclass);
    } else {
        patterns.push(json!({ "netclass": netclass, "pattern": net_name }));
    }
    if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
        &pro,
        "assign_net_to_class",
        &read,
        &settings,
    )? {
        return Ok(refusal);
    }

    Ok(CallToolResult::json(&json!({
        "assigned": true,
        "net_name": net_name,
        "netclass": netclass,
        "previous_class": previous_class,
        "file": pro.display().to_string()
    })))
}

/// Deletes as KiCad 10.0.6's Board Setup does. A class's patterns are kept and
/// pointed at the Default (`panel_setup_netclasses.cpp:753-780`): a pattern
/// naming a class that is gone resolves to an implicit class, which DRC rules
/// still match by name (`net_settings.cpp:750-769`). A pattern goes as its own
/// row does (`panel_setup_netclasses.cpp:827-834`).
async fn handle_delete_netclass(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let target = match (opt_str(args, "name"), opt_str(args, "pattern")) {
        (Some(name), None) => Deletion::Class(name),
        (None, Some(pattern)) => Deletion::Pattern(pattern),
        (None, None) => return Ok(invalid_arg("name", "give name or pattern")),
        (Some(_), Some(_)) => return Ok(invalid_arg("pattern", "give name or pattern, not both")),
    };
    let netclass = opt_str(args, "netclass");
    if netclass.is_some() && matches!(target, Deletion::Class(_)) {
        return Ok(invalid_arg("netclass", "give it only with pattern"));
    }
    if matches!(target, Deletion::Class(DEFAULT_CLASS_NAME)) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "name".to_string(),
                reason: "the Default netclass cannot be deleted".to_string(),
            },
            "The default net class is required: every other class falls back to it, so \
             KiCad's Board Setup refuses to delete it too.",
        ));
    }
    if let Some(refusal) = refuse_while_kicad_holds_the_project(ctx, &board_path).await? {
        return Ok(refusal);
    }

    let (pro, read, mut settings) = match load_project_settings(&board_path)? {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let net_settings = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: top level is not a JSON object", pro.display()))?
        .entry("net_settings")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: net_settings is not an object", pro.display()))?;
    let deleted = match target {
        Deletion::Class(name) => delete_class(net_settings, name, &pro)?,
        Deletion::Pattern(pattern) => delete_pattern(net_settings, pattern, netclass, &pro)?,
    };
    let mut body = match deleted {
        Ok(body) => body,
        Err(refusal) => return Ok(refusal),
    };
    if let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
        &pro,
        "delete_netclass",
        &read,
        &settings,
    )? {
        return Ok(refusal);
    }

    body["file"] = json!(pro.display().to_string());
    Ok(CallToolResult::json(&body))
}

/// What one `delete_netclass` call removes.
enum Deletion<'a> {
    Class(&'a str),
    Pattern(&'a str),
}

/// `netclass_patterns` as KiCad writes it, an array; none when absent or null.
fn netclass_patterns_mut<'a>(
    net_settings: &'a mut serde_json::Map<String, serde_json::Value>,
    pro: &Path,
) -> anyhow::Result<Option<&'a mut Vec<serde_json::Value>>> {
    match net_settings.get_mut("netclass_patterns") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(patterns) => patterns.as_array_mut().map(Some).ok_or_else(|| {
            anyhow::anyhow!(
                "{}: net_settings.netclass_patterns is not an array",
                pro.display()
            )
        }),
    }
}

/// Removes the class and points its patterns at the Default. The nets that
/// eeschema's label cache, `netclass_assignments`, gives the class are
/// reported and the cache left as it is: eeschema rebuilds it from the
/// schematic's labels on every save.
fn delete_class(
    net_settings: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    pro: &Path,
) -> anyhow::Result<Result<serde_json::Value, CallToolResult>> {
    {
        let mut empty = Vec::new();
        let classes = match net_settings.get_mut("classes") {
            None | Some(serde_json::Value::Null) => &mut empty,
            Some(classes) => classes.as_array_mut().ok_or_else(|| {
                anyhow::anyhow!("{}: net_settings.classes is not an array", pro.display())
            })?,
        };
        if !classes.iter().any(|c| c["name"] == json!(name)) {
            let known: Vec<&str> = classes.iter().filter_map(|c| c["name"].as_str()).collect();
            let message = format!(
                "Netclass '{}' not found in {} — available: {}.",
                name,
                pro.display(),
                if known.is_empty() {
                    "(none)".to_string()
                } else {
                    known.join(", ")
                }
            );
            return Ok(Err(stale_routing_target(
                format!("netclass {name}"),
                message,
            )));
        }
        classes.retain(|c| c["name"] != json!(name));
    }

    let mut moved: Vec<String> = Vec::new();
    if let Some(patterns) = netclass_patterns_mut(net_settings, pro)? {
        // Board Setup saves through `addSinglePatternAssignment`, which drops an
        // exact duplicate (`net_settings.cpp:602-615`), so a moved pattern the
        // Default already holds is one entry, not two.
        let mut on_default: HashSet<String> = patterns
            .iter()
            .filter(|p| p["netclass"] == json!(DEFAULT_CLASS_NAME))
            .filter_map(|p| p["pattern"].as_str().map(String::from))
            .collect();
        patterns.retain_mut(|entry| {
            if entry["netclass"] != json!(name) {
                return true;
            }
            entry["netclass"] = json!(DEFAULT_CLASS_NAME);
            let Some(text) = entry["pattern"].as_str().map(String::from) else {
                return true;
            };
            if !moved.contains(&text) {
                moved.push(text.clone());
            }
            on_default.insert(text)
        });
    }
    let label_nets: Vec<String> = net_settings
        .get("netclass_assignments")
        .and_then(|a| a.as_object())
        .map(|a| {
            a.iter()
                .filter(|(_, classes)| match classes {
                    serde_json::Value::Array(c) => c.contains(&json!(name)),
                    // One class per net before net_settings schema 4, as KiCad
                    // migrates it (`net_settings.cpp:460-476`).
                    serde_json::Value::String(c) => c == name,
                    _ => false,
                })
                .map(|(net, _)| net.clone())
                .collect()
        })
        .unwrap_or_default();

    let note = if label_nets.is_empty() {
        "KiCad reads the change on next project open. run_erc reports any schematic \
         netclass label still naming the class as undefined_netclass."
            .to_string()
    } else {
        format!(
            "Netclass labels gave '{name}' to {} net(s) when eeschema last saved \
             (netclass_assignments). While a label names it, KiCad keeps the name as a \
             class with no settings of its own, which DRC rules still match. The labels \
             are not edited: run_erc lists each as undefined_netclass.",
            label_nets.len()
        )
    };
    Ok(Ok(json!({
        "deleted_netclass": name,
        "patterns_moved_to_default": moved,
        "label_assigned_nets": label_nets,
        "note": note
    })))
}

/// Removes the entries whose text is exactly `pattern`, of the one class that
/// holds it or of `netclass`. KiCad drops an exact duplicate when it loads the
/// file, so every copy of the entry goes.
fn delete_pattern(
    net_settings: &mut serde_json::Map<String, serde_json::Value>,
    pattern: &str,
    netclass: Option<&str>,
    pro: &Path,
) -> anyhow::Result<Result<serde_json::Value, CallToolResult>> {
    let mut empty = Vec::new();
    let patterns = netclass_patterns_mut(net_settings, pro)?.unwrap_or(&mut empty);
    let mut holders: Vec<String> = patterns
        .iter()
        .filter(|p| p["pattern"] == json!(pattern))
        .filter_map(|p| p["netclass"].as_str().map(String::from))
        .collect();
    holders.sort();
    holders.dedup();
    if holders.is_empty() {
        let mut held: Vec<&str> = patterns
            .iter()
            .filter_map(|p| p["pattern"].as_str())
            .collect();
        held.sort();
        held.dedup();
        let message = format!(
            "Pattern '{}' not found in {} — patterns: {}.",
            pattern,
            pro.display(),
            if held.is_empty() {
                "(none)".to_string()
            } else {
                held.join(", ")
            }
        );
        return Ok(Err(stale_routing_target(
            format!("pattern {pattern}"),
            message,
        )));
    }
    let class = match netclass {
        Some(class) if holders.iter().any(|h| h == class) => class.to_string(),
        Some(class) => {
            let message = format!(
                "Pattern '{}' is not assigned to '{}' in {} — it is assigned to: {}.",
                pattern,
                class,
                pro.display(),
                holders.join(", ")
            );
            return Ok(Err(stale_routing_target(
                format!("pattern {pattern} on netclass {class}"),
                message,
            )));
        }
        None if holders.len() > 1 => {
            let message = format!(
                "Pattern '{}' is assigned to {} in {}; name the class whose entry goes \
                 with netclass.",
                pattern,
                holders.join(", "),
                pro.display()
            );
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: pattern.to_string(),
                    candidates: holders,
                },
                message,
            )));
        }
        None => holders.remove(0),
    };
    patterns.retain(|p| !(p["pattern"] == json!(pattern) && p["netclass"] == json!(class)));
    Ok(Ok(json!({ "deleted_pattern": pattern, "netclass": class })))
}

async fn handle_route_diff_pair(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net_pos = match require_str(args, "net_pos") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let net_neg = match require_str(args, "net_neg") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if net_neg == net_pos {
        return Ok(invalid_arg(
            "net_neg",
            &format!("must differ from net_pos ('{net_pos}'). The board is unchanged."),
        ));
    }
    let layer = match super::pcb_board::copper_layer_arg(args, Some("F.Cu")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.1) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let gap = match routing_dimension(args, "gap", 0.1) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let offset = (gap + width) / 2.0;

    // Route two parallel traces offset perpendicular to the direction
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len = (dx * dx + dy * dy).sqrt().max(1e-9);
    let perp_x = -dy / len * offset;
    let perp_y = dx / len * offset;

    let board = get_path(args, "board")?;
    let np_ipc = net_pos.clone();
    let nn_ipc = net_neg.clone();
    let layer_ipc = layer.clone();
    let outcome = with_bound_board_ipc_classified(ctx, &board, move |c, document| {
        // Both nets must exist before either side is created.
        if let Some(refusal) = routing_preflight(
            c,
            &document,
            Some(&layer_ipc),
            &[("net_pos", &np_ipc), ("net_neg", &nn_ipc)],
        )? {
            return Ok(Err(refusal));
        }
        let sides = [
            (
                &np_ipc,
                c.resolve_net_code_in(document.clone(), &np_ipc)?,
                (x1 + perp_x, y1 + perp_y, x2 + perp_x, y2 + perp_y),
            ),
            (
                &nn_ipc,
                c.resolve_net_code_in(document.clone(), &nn_ipc)?,
                (x1 - perp_x, y1 - perp_y, x2 - perp_x, y2 - perp_y),
            ),
        ];
        let items = sides
            .into_iter()
            .map(|(net, code, (x1, y1, x2, y2))| {
                let track = copperpour_ipc::builders::build_track(
                    net, code, &layer_ipc, width, x1, y1, x2, y2,
                );
                copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track")
            })
            .collect();
        // KiCad keeps the items of a CreateItems it accepts even when it
        // refuses others (`handleCreateUpdateItemsInternal` in
        // `pcbnew/api/api_handler_pcb.cpp`), so both sides go in one inside one
        // commit: a refused side drops the commit, and a pair is one undo step.
        c.run_commit("Route differential pair", |c| {
            c.create_items_in(document, items)
        })?;
        Ok(Ok(()))
    })
    .await?;
    let routed = match outcome {
        Ok(BoardBinding::Bound(routed)) => routed,
        Ok(BoardBinding::Unserved { message, .. }) => {
            let refusal =
                format!("KiCAD must be running with the board loaded (IPC error: {message})");
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::EditorUnavailable {
                    editor: "pcb".to_string(),
                    reason: message,
                },
                refusal,
            ));
        }
        // A commit whose drop KiCad did not confirm is ipc_outcome_unknown.
        Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
    };
    if let Err(refusal) = routed {
        return Ok(refusal);
    }

    Ok(CallToolResult::json(&json!({
        "net_pos": net_pos, "net_neg": net_neg,
        "layer": layer, "width": width, "gap": gap,
        "zone_refill": routing_zone_refill()
    })))
}

/// Manual live acceptance gate for the final #337 undo boundary.
///
/// KiCad IPC can create a named commit but exposes no command that invokes the
/// editor's Undo action. This test therefore performs the complete import,
/// proves that routing appeared, and then waits for the operator to press
/// Ctrl+Z once in PCB Editor. It passes only when the exact pre-import IPC
/// snapshot returns. The UI action is test evidence; Copperpour's runtime remains
/// IPC-only.
#[cfg(test)]
mod specctra_live_undo_test {
    use super::*;
    // The live undo test routes through Freerouting (#210).
    #[cfg(feature = "freerouting")]
    use {
        crate::router::ToolRouter,
        crate::tools::ServerConfig,
        std::sync::Arc,
        std::time::{Duration, Instant},
    };

    #[cfg(feature = "freerouting")]
    fn response_json(result: &CallToolResult) -> serde_json::Value {
        match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => {
                serde_json::from_str(text).expect("handler returned JSON text")
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    #[test]
    fn created_route_items_must_return_unique_kicad_ids() {
        use copperpour_ipc::gen::kiapi::board::types::{Track, Via};
        use copperpour_ipc::gen::kiapi::common::types::Kiid;

        let track = Track {
            id: Some(Kiid {
                value: "track-id".into(),
            }),
            ..Default::default()
        };
        let via = Via {
            id: Some(Kiid {
                value: "via-id".into(),
            }),
            ..Default::default()
        };
        let items = vec![
            copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track"),
            copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via"),
        ];
        assert_eq!(
            created_route_item_ids(&items).unwrap(),
            ["track-id", "via-id"]
        );

        let duplicate = vec![items[0].clone(), items[0].clone()];
        assert!(created_route_item_ids(&duplicate)
            .unwrap_err()
            .to_string()
            .contains("duplicate"));
    }

    #[tokio::test]
    #[ignore = "requires a disposable locked fixture open in KiCad and one manual Ctrl+Z"]
    #[cfg(feature = "freerouting")]
    async fn one_undo_restores_the_exact_pre_import_board_snapshot() {
        let board = std::path::PathBuf::from(
            crate::app_dirs::env_var("LIVE_SPECCTRA_BOARD")
                .expect("set COPPERPOUR_LIVE_SPECCTRA_BOARD to the disposable open board"),
        )
        .canonicalize()
        .expect("resolve disposable board");
        let ipc_address = std::env::var("KICAD_API_SOCKET")
            .expect("set KICAD_API_SOCKET to the PCB Editor IPC endpoint");
        let kicad_cli = std::env::var("KICAD_CLI_PATH").unwrap_or_else(|_| "kicad-cli".into());
        let freerouting_jar = std::path::PathBuf::from(
            std::env::var_os("FREEROUTING_JAR").expect("set FREEROUTING_JAR"),
        );
        let client = copperpour_ipc::KiCadIpcClient::new(&ipc_address);
        let document = client.find_open_board(&board).expect("find open board");
        let before = client
            .save_document_to_string_in(document.clone())
            .expect("capture board before import");
        let rules = client
            .get_effective_routing_rules_in(document.clone())
            .expect("capture routing rules");
        let export = crate::specctra::export_dsn(&board, &before, &rules)
            .expect("export locked-routing fixture");

        let temp = tempfile::tempdir().expect("create output directory");
        let dsn = temp.path().join("board.dsn");
        let manifest = temp.path().join("board.dsn.copperpour.json");
        let ses = temp.path().join("board.ses");
        let candidate = temp.path().join("board.freerouted.kicad_pcb");
        std::fs::write(&dsn, export.dsn).expect("write deterministic DSN");
        std::fs::write(&manifest, export.manifest).expect("write reverse manifest");
        crate::autorouting::freerouting::mcp::route_local(
            &freerouting_jar,
            &dsn,
            &ses,
            &crate::autorouting::freerouting::mcp::RouteSettings {
                max_passes: Some(20),
                optimizer_enabled: Some(false),
                job_timeout_seconds: Some(120),
                optimize_seconds: None,
                optimizer_max_passes: None,
                optimizer_improvement_threshold: None,
                plane_nets: None,
                plane_as_obstacle: None,
                router_settings: None,
                poll_interval: Duration::from_secs(2),
                overall_timeout: Duration::from_secs(180),
            },
            &serde_json::Map::new(),
        )
        .await
        .expect("route deterministic DSN through local Freerouting MCP");
        let ctx = ToolContext::new(
            ServerConfig {
                kicad_cli,
                kicad_binary: String::new(),
                ipc_address: ipc_address.clone(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        );
        let result = handle_apply_specctra_ses(
            &json!({
                "board": board,
                "ses_path": ses,
                "manifest_path": manifest,
                "candidate_output_path": candidate
            }),
            &ctx,
        )
        .await
        .expect("apply handler returned");
        assert!(!result.is_error, "{}", response_json(&result));
        let body = response_json(&result);
        assert_eq!(body["success"], true);
        assert_eq!(body["undo_description"], "Import Freerouting SES");
        assert!(body["created_count"].as_u64().unwrap_or(0) > 0);

        let after = client
            .save_document_to_string_in(document.clone())
            .expect("capture board after import");
        assert_ne!(after, before, "import created no observable board change");
        eprintln!("LIVE_UNDO_READY: press Ctrl+Z once in PCB Editor");

        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let observed = client
                .save_document_to_string_in(document.clone())
                .expect("observe board while waiting for undo");
            if observed == before {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "one Ctrl+Z did not restore the exact pre-import IPC snapshot within 60 seconds"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod add_net_format_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    /// Runs add_net against a throwaway copy of `board` and returns the
    /// handler result together with the file as it stands afterwards, so a
    /// test can assert both what the caller was told and what was written.
    async fn add_net_to(board: &str) -> (CallToolResult, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, board).unwrap();
        let result = handle_add_net(
            &json!({ "board": path.to_str().unwrap(), "net_name": "NEWNET" }),
            &test_ctx(),
        )
        .await
        .expect("handler should return");
        let after = std::fs::read_to_string(&path).unwrap();
        (result, after)
    }

    fn text_of(result: &CallToolResult) -> String {
        match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        }
    }

    /// A KiCad 10 board has no net table at all, so there is nothing an insert
    /// can add. Writing one anyway is the "reports success, does nothing"
    /// pattern — the board would be unchanged in KiCad's eyes while the caller
    /// was told the net existed.
    #[tokio::test]
    async fn a_kicad_10_board_is_refused_rather_than_silently_edited() {
        let board = "(kicad_pcb\n\t(version 20260206)\n\
            \t(segment (start 0 0) (end 1 0) (net \"GND\"))\n)\n";
        let (result, after) = add_net_to(board).await;
        assert!(result.is_error, "must fail closed: {}", text_of(&result));
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsupported_capability")
        );
        let msg = text_of(&result);
        assert!(msg.contains("KiCad 10"), "{msg}");
        assert!(msg.contains("route_trace"), "must point somewhere: {msg}");
        assert_eq!(after, board, "the board must not be touched");
    }

    /// Even with no net named anywhere, the format version still identifies a
    /// KiCad 10 board, and refusing is the safe direction when structure alone
    /// cannot say.
    #[tokio::test]
    async fn a_blank_kicad_10_board_is_refused_on_its_version() {
        let board = "(kicad_pcb\n\t(version 20260306)\n\t(generator \"pcbnew\")\n)\n";
        let (result, after) = add_net_to(board).await;
        assert!(result.is_error, "{}", text_of(&result));
        assert_eq!(after, board);
    }

    #[tokio::test]
    async fn a_legacy_board_still_gets_its_net() {
        let board = "(kicad_pcb\n  (version 20241229)\n  (net 0 \"\")\n  (net 1 \"GND\")\n)\n";
        let (result, after) = add_net_to(board).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(
            after,
            "(kicad_pcb\n  (version 20241229)\n  (net 0 \"\")\n  (net 1 \"GND\")\n\t(net 2 \"NEWNET\")\n)\n"
        );
    }

    #[tokio::test]
    async fn an_existing_legacy_net_returns_its_id_without_writing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("board.kicad_pcb");
        let original = "(kicad_pcb\n\t(version 20241229)\n\t(net 0 \"\")\n\t(net 7 \"GND\")\n)\n";
        std::fs::write(&path, original).unwrap();

        let result = handle_add_net(
            &json!({ "board": path.to_str().unwrap(), "net_name": "GND" }),
            &test_ctx(),
        )
        .await
        .expect("handler should return");
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["net_id"], 7);
        assert_eq!(body["created"], false);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[tokio::test]
    async fn a_new_legacy_net_escapes_its_name_and_preserves_crlf() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("board.kicad_pcb");
        let original = "(kicad_pcb\r\n\t(version 20241229)\r\n\t(net 0 \"\")\r\n)\r\n";
        std::fs::write(&path, original).unwrap();
        let result = handle_add_net(
            &json!({ "board": path.to_str().unwrap(), "net_name": "A\\\"B" }),
            &test_ctx(),
        )
        .await
        .expect("handler should return");
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "(kicad_pcb\r\n\t(version 20241229)\r\n\t(net 0 \"\")\r\n\t(net 1 \"A\\\\\\\"B\")\r\n)\r\n"
        );
    }

    /// The old id was `content.matches("(net ").count()`, which counted every
    /// reference on every pad, segment and zone — so on any real board the
    /// "next" id collided with ids already in use.
    #[tokio::test]
    async fn the_next_id_is_one_past_the_highest_not_a_count_of_occurrences() {
        let board = "(kicad_pcb\n  (version 20241229)\n  (net 0 \"\")\n  (net 1 \"GND\")\n  \
            (net 7 \"VCC\")\n  (segment (start 0 0) (end 1 0) (net 7))\n  \
            (segment (start 1 0) (end 2 0) (net 7))\n)\n";
        let (result, after) = add_net_to(board).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert!(after.contains("(net 8 \"NEWNET\")"), "{after}");
    }

    /// A 9.99 development build wrote the legacy shape with a 2025 version
    /// number; treating it as KiCad 10 on the version alone would refuse a
    /// board that an insert works perfectly well on.
    #[tokio::test]
    async fn a_9_99_development_format_is_treated_as_legacy() {
        let board = "(kicad_pcb\n  (version 20250610)\n  (net 0 \"\")\n)\n";
        let (result, after) = add_net_to(board).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert!(after.contains("(net 1 \"NEWNET\")"), "{after}");
    }
}

/// Netclasses live in `<project>.kicad_pro` since KiCad 7, not the board.
/// The old handlers inserted a `(netclass …)` node into the `.kicad_pcb` —
/// as a direct child of `(kicad_pcb` on any modern board, a token pcbnew's
/// parser rejects outright, so the board no longer loaded (#190).
#[cfg(test)]
mod netclass_tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::router::ToolRouter;
    use crate::tools::pcb_board::board_mock::spawn_kicad_holding_boards;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ctx_talking_to("")
    }

    fn ctx_talking_to(address: &str) -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: address.to_string(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    const BOARD: &str = "(kicad_pcb\n\t(version 20250610)\n\t(generator \"pcbnew\")\n)\n";

    /// A board plus, optionally, the sibling `.kicad_pro` KiCad writes.
    fn fixture(with_project: bool) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("demo.kicad_pcb");
        std::fs::write(&board, BOARD).unwrap();
        if with_project {
            std::fs::write(
                dir.path().join("demo.kicad_pro"),
                serde_json::to_string_pretty(&json!({
                    "board": { "design_settings": {} },
                    "meta": { "filename": "demo.kicad_pro", "version": 3 }
                }))
                .unwrap(),
            )
            .unwrap();
        }
        (dir, board)
    }

    fn text_of(r: &CallToolResult) -> String {
        match r.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    fn project_json(board: &std::path::Path) -> serde_json::Value {
        let pro = board.with_extension("kicad_pro");
        serde_json::from_str(&std::fs::read_to_string(pro).unwrap()).unwrap()
    }

    async fn create(board: &std::path::Path, args: serde_json::Value) -> CallToolResult {
        let mut args = args;
        args["board"] = json!(board.to_str().unwrap());
        handle_create_netclass(&args, &test_ctx()).await.unwrap()
    }

    async fn assign(board: &std::path::Path, net: &str, class: &str) -> CallToolResult {
        handle_assign_net_to_class(
            &json!({ "board": board.to_str().unwrap(), "net_name": net, "netclass": class }),
            &test_ctx(),
        )
        .await
        .unwrap()
    }

    async fn served_handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    /// A `tools/call` the way a client makes it, so the advertised schema is
    /// enforced before the handler runs.
    async fn served(
        handler: &McpHandler,
        tool: &str,
        board: &std::path::Path,
        args: serde_json::Value,
    ) -> CallToolResult {
        let mut arguments = args;
        arguments["board"] = json!(board.to_str().unwrap());
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        assert!(response.error.is_none(), "tool errors are MCP results");
        serde_json::from_value(response.result.expect("a result"))
            .expect("result uses the advertised MCP shape")
    }

    /// The board file is data KiCad refuses if a netclass node lands in it;
    /// the class must go into the project file and the board must not change
    /// by a single byte.
    #[tokio::test]
    async fn create_netclass_writes_the_project_file_and_leaves_the_board_alone() {
        let (_dir, board) = fixture(true);
        let result = create(
            &board,
            json!({ "name": "HV", "clearance": 0.5, "trace_width": 0.3 }),
        )
        .await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);

        let pro = project_json(&board);
        let classes = pro["net_settings"]["classes"].as_array().unwrap();
        let hv = classes
            .iter()
            .find(|c| c["name"] == "HV")
            .expect("HV class in net_settings.classes");
        assert_eq!(hv["clearance"], json!(0.5));
        assert_eq!(hv["track_width"], json!(0.3));
        assert_eq!(hv["via_diameter"], json!(0.8));
        assert_eq!(hv["via_drill"], json!(0.4));
        // The existing project content survives the edit.
        assert_eq!(pro["meta"]["filename"], json!("demo.kicad_pro"));
    }

    /// #326: a Default written with only the four PCB fields leaves KiCad's
    /// schematic side resolved from nothing — Eeschema silently refuses to
    /// place a junction anywhere in the project. KiCad replaces its own seeded
    /// default with whatever the file holds and backfills nothing into it, so
    /// the file must carry the whole class.
    #[tokio::test]
    async fn create_netclass_writes_the_default_class_complete() {
        let (_dir, board) = fixture(true);
        let result = create(&board, json!({ "name": "Default" })).await;
        assert!(!result.is_error, "{}", text_of(&result));

        let pro = project_json(&board);
        let default = pro["net_settings"]["classes"][0].clone();
        assert_eq!(default["wire_width"], json!(6), "{default}");
        assert_eq!(default["bus_width"], json!(12), "{default}");
        assert_eq!(default["line_style"], json!(0), "{default}");
        // KiCad's own values, not this tool's schema defaults: a written
        // Default replaces the seeded one, so anything else silently re-specs
        // the board's routing rules.
        assert_eq!(default["track_width"], json!(0.2), "{default}");
        assert_eq!(default["via_diameter"], json!(0.6), "{default}");
        assert_eq!(default["via_drill"], json!(0.3), "{default}");
        assert_eq!(default["diff_pair_width"], json!(0.2), "{default}");
        assert_eq!(default["diff_pair_gap"], json!(0.25), "{default}");
        assert_eq!(default["diff_pair_via_gap"], json!(0.25), "{default}");
        assert_eq!(default["priority"], json!(i32::MAX), "{default}");
        for key in ["schematic_color", "pcb_color", "tuning_profile"] {
            assert!(default.get(key).is_some(), "{key} missing from {default}");
        }
    }

    /// The caller still wins over KiCad's values on the Default.
    #[tokio::test]
    async fn create_netclass_lets_the_caller_override_the_default_class() {
        let (_dir, board) = fixture(true);
        create(
            &board,
            json!({ "name": "Default", "trace_width": 0.35, "diff_pair_gap": 0.18 }),
        )
        .await;

        let default = project_json(&board)["net_settings"]["classes"][0].clone();
        assert_eq!(default["track_width"], json!(0.35), "{default}");
        assert_eq!(default["diff_pair_gap"], json!(0.18), "{default}");
        assert_eq!(default["diff_pair_width"], json!(0.2), "{default}");
        assert_eq!(default["wire_width"], json!(6), "{default}");
    }

    /// The repair path. A project written by an older Konnect already holds a
    /// four-field Default, and KiCad cannot recover it: `addMissingDefaults`
    /// fills other classes *from* the Default, never the Default itself. So
    /// the update path fills what is absent — and nothing else, or this
    /// reintroduces #220.
    #[tokio::test]
    async fn create_netclass_backfills_an_incomplete_default_without_touching_set_values() {
        let (_dir, board) = fixture(true);
        let pro_path = board.with_extension("kicad_pro");
        let mut pro = project_json(&board);
        pro["net_settings"] = json!({
            "classes": [{
                "name": "Default", "priority": 0,
                "clearance": 1.5, "track_width": 0.25,
                "via_drill": 0.4, "via_diameter": 0.8,
                "diff_pair_gap": 0.3
            }],
            "meta": { "version": 5 },
            "netclass_patterns": []
        });
        std::fs::write(&pro_path, serde_json::to_string_pretty(&pro).unwrap()).unwrap();

        let result = create(&board, json!({ "name": "Default" })).await;
        assert!(!result.is_error, "{}", text_of(&result));

        let default = project_json(&board)["net_settings"]["classes"][0].clone();
        assert_eq!(default["wire_width"], json!(6), "{default}");
        assert_eq!(default["bus_width"], json!(12), "{default}");
        // Everything the file already stated survives, priority included:
        // absent is repaired, present is left alone.
        assert_eq!(default["clearance"], json!(1.5), "{default}");
        assert_eq!(default["track_width"], json!(0.25), "{default}");
        assert_eq!(default["diff_pair_gap"], json!(0.3), "{default}");
        assert_eq!(default["diff_pair_width"], json!(0.2), "{default}");
        assert_eq!(default["priority"], json!(0), "{default}");

        let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        let note = echoed["note"].as_str().unwrap_or_default();
        assert!(note.contains("wire_width"), "{note}");
        assert!(note.contains("diff_pair_via_gap"), "{note}");
        assert!(!note.contains("clearance"), "{note}");
        assert!(!note.contains("diff_pair_gap"), "{note}");
    }

    /// Only the Default carries the completeness requirement. A named class
    /// that omits a field inherits it, so writing the full set here would
    /// sever that inheritance and freeze the class against later edits to the
    /// Default.
    #[tokio::test]
    async fn create_netclass_leaves_a_named_class_sparse() {
        let (_dir, board) = fixture(true);
        let result = create(&board, json!({ "name": "HV", "clearance": 0.5 })).await;

        let hv = project_json(&board)["net_settings"]["classes"][0].clone();
        assert!(hv.get("wire_width").is_none(), "{hv}");
        // The reply reports the class as stored: null where it sets nothing.
        let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        for key in ["diff_pair_width", "diff_pair_gap", "diff_pair_via_gap"] {
            assert!(hv.get(key).is_none(), "{key}: {hv}");
            assert!(
                echoed.get(key).is_some_and(|v| v.is_null()),
                "{key}: {echoed}"
            );
        }
        // KiCad's constructor gives every non-default class -1.
        assert_eq!(hv["priority"], json!(-1), "{hv}");
    }

    /// A project with no Default in its file keeps the one KiCad seeds at
    /// construction, which is complete. Inventing a Default alongside a named
    /// class would replace that healthy class with this tool's idea of it —
    /// the same failure as #326, wearing a different hat.
    #[tokio::test]
    async fn create_netclass_does_not_invent_a_default_alongside_a_named_class() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;

        let classes = project_json(&board)["net_settings"]["classes"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(classes.len(), 1, "{classes:?}");
        assert_eq!(classes[0]["name"], json!("HV"), "{classes:?}");
    }

    /// The name is what makes a class the default, not its place in the array:
    /// `SetName` sets `m_isDefault` on an exact match and the loader branches
    /// on that alone. A sparse class sitting at index 0 is ordinary.
    #[tokio::test]
    async fn create_netclass_treats_the_default_by_name_not_by_position() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;
        create(&board, json!({ "name": "Default" })).await;

        let classes = project_json(&board)["net_settings"]["classes"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(classes[0]["name"], json!("HV"), "{classes:?}");
        assert!(classes[0].get("wire_width").is_none(), "{classes:?}");
        assert_eq!(classes[1]["name"], json!("Default"), "{classes:?}");
        assert_eq!(classes[1]["wire_width"], json!(6), "{classes:?}");
    }

    /// No project file means nowhere KiCad would ever read the class from;
    /// inventing one risks orphan settings, so the tool refuses instead.
    #[tokio::test]
    async fn create_netclass_without_a_project_file_refuses_and_writes_nothing() {
        let (dir, board) = fixture(false);
        let result = create(&board, json!({ "name": "HV" })).await;
        assert!(result.is_error, "{}", text_of(&result));
        assert!(
            text_of(&result).contains("kicad_pro"),
            "{}",
            text_of(&result)
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
        assert!(!dir.path().join("demo.kicad_pro").exists());
    }

    /// Same name twice updates in place — KiCad keys classes by name and two
    /// entries with one name is undefined behaviour in its dialog.
    #[tokio::test]
    async fn create_netclass_updates_an_existing_class_in_place() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV", "clearance": 0.3 })).await;
        let second = create(&board, json!({ "name": "HV", "clearance": 0.6 })).await;
        assert!(!second.is_error, "{}", text_of(&second));

        let pro = project_json(&board);
        let classes = pro["net_settings"]["classes"].as_array().unwrap();
        assert_eq!(
            classes.iter().filter(|c| c["name"] == "HV").count(),
            1,
            "{classes:?}"
        );
        assert_eq!(classes[0]["clearance"], json!(0.6));
    }

    /// Re-running the tool is how a caller adjusts one setting of a class it
    /// already tuned. Every argument carries a schema default, so applying
    /// those defaults on an update silently reset the three settings the
    /// caller did not name — the clearance a board was routed to, gone on a
    /// call that only meant to widen a track.
    #[tokio::test]
    async fn create_netclass_leaves_settings_the_caller_did_not_name_alone() {
        let (_dir, board) = fixture(true);
        create(
            &board,
            json!({ "name": "HV", "clearance": 1.5, "trace_width": 0.5,
                    "via_drill": 0.45, "via_diameter": 0.85 }),
        )
        .await;
        let second = create(&board, json!({ "name": "HV", "trace_width": 0.9 })).await;
        assert!(!second.is_error, "{}", text_of(&second));

        let pro = project_json(&board);
        let hv = pro["net_settings"]["classes"][0].clone();
        assert_eq!(hv["track_width"], json!(0.9), "the named value changes");
        assert_eq!(hv["clearance"], json!(1.5), "{hv}");
        assert_eq!(hv["via_drill"], json!(0.45), "{hv}");
        assert_eq!(hv["via_diameter"], json!(0.85), "{hv}");

        // The result echoes the stored class, not the one argument passed.
        let echoed: serde_json::Value = serde_json::from_str(&text_of(&second)).unwrap();
        assert_eq!(echoed["clearance"], json!(1.5));
        assert_eq!(echoed["trace_width"], json!(0.9));
    }

    /// With the defaults gone from the update path, a call that names no value
    /// decides nothing — so it must not write. `write_project_if_unchanged`
    /// re-serialises the whole document rather than patching it, so saving
    /// anyway rewrites every line of the project file for a call that is, in
    /// effect, a read.
    #[tokio::test]
    async fn a_call_that_changes_nothing_leaves_the_project_file_untouched() {
        let (_dir, board) = fixture(true);
        let held = json!({ "name": "HV", "clearance": 1.5, "diff_pair_gap": 0.15 });
        create(&board, held.clone()).await;

        // Re-written by hand in a shape the serialiser would not produce, so
        // any save at all is visible in the bytes.
        let pro = board.with_extension("kicad_pro");
        let compact = serde_json::to_string(
            &serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&pro).unwrap())
                .unwrap(),
        )
        .unwrap();
        std::fs::write(&pro, &compact).unwrap();

        // Naming no value at all: a read.
        let result = create(&board, json!({ "name": "HV" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), compact);
        // It still reports what the class holds.
        let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(echoed["clearance"], json!(1.5));
        assert_eq!(echoed["updated_existing"], json!(true));

        // Naming the values it already holds: also nothing to decide.
        create(&board, held).await;
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), compact);

        // A real change still writes.
        create(&board, json!({ "name": "HV", "clearance": 0.9 })).await;
        assert_ne!(std::fs::read_to_string(&pro).unwrap(), compact);
    }

    /// A new class still gets the documented defaults for whatever the caller
    /// leaves out — the fix above must not turn creation into a partial class.
    #[tokio::test]
    async fn a_new_class_is_still_created_with_the_documented_defaults() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;

        let hv = project_json(&board)["net_settings"]["classes"][0].clone();
        assert_eq!(hv["clearance"], json!(0.2), "{hv}");
        assert_eq!(hv["track_width"], json!(0.25), "{hv}");
        assert_eq!(hv["via_drill"], json!(0.4), "{hv}");
        assert_eq!(hv["via_diameter"], json!(0.8), "{hv}");
    }

    /// #777: the differential-pair settings KiCad keeps per class are written
    /// as given, and the reply reports the stored class.
    #[tokio::test]
    async fn create_netclass_writes_the_differential_pair_settings_it_is_given() {
        let (_dir, board) = fixture(true);
        let result = create(
            &board,
            json!({ "name": "USB", "diff_pair_width": 0.18, "diff_pair_gap": 0.15,
                    "diff_pair_via_gap": 0.3 }),
        )
        .await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);

        let usb = project_json(&board)["net_settings"]["classes"][0].clone();
        assert_eq!(usb["diff_pair_width"], json!(0.18), "{usb}");
        assert_eq!(usb["diff_pair_gap"], json!(0.15), "{usb}");
        assert_eq!(usb["diff_pair_via_gap"], json!(0.3), "{usb}");
        let echoed: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(echoed["diff_pair_width"], json!(0.18), "{echoed}");
        assert_eq!(echoed["diff_pair_gap"], json!(0.15), "{echoed}");
        assert_eq!(echoed["diff_pair_via_gap"], json!(0.3), "{echoed}");
    }

    /// Updating one differential-pair setting leaves every other setting the
    /// class holds alone, and the reply reports the class as stored.
    #[tokio::test]
    async fn create_netclass_updates_one_differential_pair_setting_alone() {
        let (_dir, board) = fixture(true);
        create(
            &board,
            json!({ "name": "USB", "clearance": 0.15, "diff_pair_width": 0.18,
                    "diff_pair_gap": 0.15, "diff_pair_via_gap": 0.3 }),
        )
        .await;
        let second = create(&board, json!({ "name": "USB", "diff_pair_gap": 0.12 })).await;
        assert!(!second.is_error, "{}", text_of(&second));

        let usb = project_json(&board)["net_settings"]["classes"][0].clone();
        assert_eq!(usb["diff_pair_gap"], json!(0.12), "the named value changes");
        assert_eq!(usb["diff_pair_width"], json!(0.18), "{usb}");
        assert_eq!(usb["diff_pair_via_gap"], json!(0.3), "{usb}");
        assert_eq!(usb["clearance"], json!(0.15), "{usb}");
        let echoed: serde_json::Value = serde_json::from_str(&text_of(&second)).unwrap();
        assert_eq!(echoed["diff_pair_width"], json!(0.18), "{echoed}");
        assert_eq!(echoed["diff_pair_gap"], json!(0.12), "{echoed}");
    }

    /// Every setting `create_netclass` writes, `get_netclasses` reads back as
    /// the class's own: a row missing from the shared mapping is neither
    /// written nor reported.
    #[tokio::test]
    async fn every_setting_create_netclass_writes_reads_back_as_its_own() {
        let (_dir, board) = fixture_with_nets(&["USB_P"]);
        let written = json!({
            "clearance": 0.11, "trace_width": 0.12, "via_drill": 0.13, "via_diameter": 0.14,
            "diff_pair_width": 0.15, "diff_pair_gap": 0.16, "diff_pair_via_gap": 0.17
        });
        let mut args = written.clone();
        args["name"] = json!("USB");
        create(&board, args).await;

        let body = get_classes(&board).await;
        let usb = body["netclasses"][0].clone();
        for (arg, value) in written.as_object().unwrap() {
            assert_eq!(&usb[arg], value, "{arg}: {usb}");
        }
        assert_eq!(usb["inherits"], json!([]), "{usb}");
    }

    /// The advertised schema types each differential-pair setting a number
    /// above zero, so a served call breaking either is refused by name before
    /// the handler runs, and nothing is written. A direct call meets the same
    /// bound in the handler, before the guard as every argument error is: with
    /// KiCad holding the board, a valid value meets the guard and zero still
    /// meets the bound.
    #[tokio::test]
    async fn differential_pair_settings_out_of_bounds_are_refused_by_name() {
        let (_dir, board) = fixture(true);
        let pro = board.with_extension("kicad_pro");
        let before = std::fs::read_to_string(&pro).unwrap();
        let def = tools()
            .into_iter()
            .find(|tool| tool.name == "create_netclass")
            .expect("create_netclass is registered");
        let handler = served_handler().await;

        for field in ["diff_pair_width", "diff_pair_gap", "diff_pair_via_gap"] {
            let call = |value: serde_json::Value| {
                let mut args = json!({ "board": "/b.kicad_pcb", "name": "USB" });
                args[field] = value;
                args
            };
            assert!(def.input_validator.is_valid(&call(json!(0.2))), "{field}");
            for value in [json!(0), json!(-0.1), json!("0.2"), json!(null)] {
                assert!(
                    !def.input_validator.is_valid(&call(value.clone())),
                    "the schema accepts {field} {value}"
                );
                let mut args = json!({ "name": "USB" });
                args[field] = value.clone();
                let result = served(&handler, "create_netclass", &board, args).await;
                assert_eq!(
                    crate::mcp::error::extract_error_kind(&result).as_deref(),
                    Some("invalid_argument"),
                    "{field} / {value}"
                );
                let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
                assert_eq!(body["error"]["field"], json!(field), "{field} / {value}");
            }
            let kicad = spawn_kicad_holding_boards(&[&board], |_| None);
            let held = ctx_talking_to(kicad.address());
            let guarded = handle_create_netclass(
                &json!({ "board": board.to_str().unwrap(), "name": "USB", field: 0.2 }),
                &held,
            )
            .await
            .unwrap();
            assert!(
                text_of(&guarded).contains("holds this board open"),
                "the mock KiCad holds the board: {}",
                text_of(&guarded)
            );
            let direct = handle_create_netclass(
                &json!({ "board": board.to_str().unwrap(), "name": "USB", field: 0 }),
                &held,
            )
            .await
            .unwrap();
            assert_eq!(
                crate::mcp::error::extract_error_kind(&direct).as_deref(),
                Some("invalid_argument"),
                "a direct call with {field} 0, KiCad holding the board: {}",
                text_of(&direct)
            );
        }
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    /// Served and refused by name, naming the value the class would have
    /// held: an expected refusal, so no issue report, and the project file is
    /// left as it was.
    #[cfg(feature = "issue-reporting")]
    async fn assert_dimension_refused(
        board: &Path,
        args: serde_json::Value,
        field: &str,
        says: &str,
    ) {
        let pro = board.with_extension("kicad_pro");
        let before = std::fs::read_to_string(&pro).unwrap();
        let handler = served_handler().await;
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

        let result = served(&handler, "create_netclass", board, args).await;
        assert!(result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!(field), "{body}");
        assert!(text_of(&result).contains(says), "{body}");
        assert!(reporter.list_pending().is_empty());
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), before);
    }

    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn create_netclass_refuses_a_zero_track_width() {
        let (_dir, board) = fixture(true);
        let args = json!({ "name": "HV", "trace_width": 0 });
        assert_dimension_refused(&board, args, "trace_width", "track width of 0 mm").await;
    }

    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn create_netclass_refuses_a_negative_clearance() {
        let (_dir, board) = fixture(true);
        let args = json!({ "name": "HV", "clearance": -0.1 });
        assert_dimension_refused(&board, args, "clearance", "clearance of -0.1 mm").await;
    }

    /// #1318's call: a drill alone, so a new class's 0.8 mm via applies.
    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn create_netclass_refuses_a_drill_the_default_via_cannot_hold() {
        let (_dir, board) = fixture(true);
        let args = json!({ "name": "HV", "via_drill": 1.0 });
        assert_dimension_refused(&board, args, "via_drill", "1 mm via drill in a 0.8 mm via").await;
    }

    /// An update keeps the drill the class holds, so a via shrunk onto it is
    /// refused.
    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn create_netclass_refuses_a_via_shrunk_onto_the_drill_it_keeps() {
        let (_dir, board) = fixture(true);
        create(
            &board,
            json!({ "name": "HV", "via_drill": 0.3, "via_diameter": 0.6 }),
        )
        .await;
        let args = json!({ "name": "HV", "via_diameter": 0.3 });
        assert_dimension_refused(
            &board,
            args,
            "via_drill",
            "0.3 mm via drill in a 0.3 mm via",
        )
        .await;
    }

    /// A class saved without a via diameter takes the Default's. The drill is
    /// checked against it, and the inherited value stays out of the class.
    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn create_netclass_checks_a_drill_against_the_inherited_via() {
        let (_dir, board) = fixture(true);
        let pro = board.with_extension("kicad_pro");
        let mut project = project_json(&board);
        project["net_settings"] = json!({
            "classes": [
                { "name": "Default", "via_diameter": 0.5, "via_drill": 0.25 },
                { "name": "HV", "priority": -1, "via_drill": 0.3 }
            ],
            "meta": { "version": 5 },
            "netclass_patterns": []
        });
        std::fs::write(&pro, serde_json::to_string_pretty(&project).unwrap()).unwrap();

        let args = json!({ "name": "HV", "via_drill": 0.5 });
        assert_dimension_refused(
            &board,
            args,
            "via_drill",
            "0.5 mm via drill in a 0.5 mm via",
        )
        .await;

        let accepted = create(&board, json!({ "name": "HV", "via_drill": 0.4 })).await;
        assert!(!accepted.is_error, "{}", text_of(&accepted));
        let hv = project_json(&board)["net_settings"]["classes"][1].clone();
        assert_eq!(hv["via_drill"], json!(0.4), "{hv}");
        assert!(hv.get("via_diameter").is_none(), "{hv}");
    }

    /// A project file that is not JSON is refused by every tool, and one whose
    /// net settings are not the shape KiCad writes is refused by the writers.
    /// Neither file changes.
    #[tokio::test]
    async fn a_malformed_project_file_is_refused_and_left_alone() {
        let (_dir, board) = fixture(true);
        let pro = board.with_extension("kicad_pro");
        let handler = served_handler().await;
        let write = (
            "create_netclass",
            json!({ "name": "USB", "diff_pair_gap": 0.15 }),
        );
        let read = ("get_netclasses", json!({}));
        let delete_class = ("delete_netclass", json!({ "name": "USB" }));
        let delete_pattern = ("delete_netclass", json!({ "pattern": "USB_DP" }));
        for (text, reason, calls) in [
            (
                "{ \"net_settings\": ",
                "is not valid JSON",
                vec![write.clone(), read, delete_class.clone()],
            ),
            (
                "{ \"net_settings\": [] }",
                "net_settings is not an object",
                vec![write, delete_class.clone()],
            ),
            (
                "{ \"net_settings\": { \"classes\": {} } }",
                "net_settings.classes is not an array",
                vec![delete_class],
            ),
            (
                "{ \"net_settings\": { \"netclass_patterns\": {} } }",
                "net_settings.netclass_patterns is not an array",
                vec![delete_pattern],
            ),
        ] {
            std::fs::write(&pro, text).unwrap();
            for (tool, args) in calls {
                let result = served(&handler, tool, &board, args).await;
                assert!(result.is_error, "{tool} on {text:?}: {}", text_of(&result));
                assert!(text_of(&result).contains(reason), "{}", text_of(&result));
                assert_eq!(std::fs::read_to_string(&pro).unwrap(), text, "{tool}");
            }
        }
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    /// The project KiCad wrote in `netclass_diff_pair_kicad10.README.md`: its
    /// own Default, `USB` setting all three differential-pair values and
    /// `Power` setting none.
    fn kicad_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for file in [
            "netclass_diff_pair_kicad10.kicad_pro",
            "netclass_diff_pair_kicad10.kicad_pcb",
        ] {
            std::fs::copy(fixtures.join(file), dir.path().join(file))
                .expect("the fixture is committed beside the tests");
        }
        let board = dir.path().join("netclass_diff_pair_kicad10.kicad_pcb");
        (dir, board)
    }

    /// On a project KiCad wrote, a class's own differential-pair values read
    /// as its own, and one setting none reads the Default's width and gap,
    /// named in `inherits`, and no via gap.
    #[tokio::test]
    async fn a_kicad_written_project_reads_explicit_and_inherited_differential_pair_settings() {
        let (_dir, board) = kicad_fixture();
        let body = get_classes(&board).await;
        let class = |name: &str| {
            body["netclasses"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == name)
                .unwrap()
                .clone()
        };

        let usb = class("USB");
        assert_eq!(usb["diff_pair_width"], json!(0.18), "{usb}");
        assert_eq!(usb["diff_pair_gap"], json!(0.15), "{usb}");
        assert_eq!(usb["diff_pair_via_gap"], json!(0.3), "{usb}");
        assert_eq!(usb["inherits"], json!([]), "{usb}");

        let power = class("Power");
        assert_eq!(power["diff_pair_width"], json!(0.2), "{power}");
        assert_eq!(power["diff_pair_gap"], json!(0.25), "{power}");
        assert!(power["diff_pair_via_gap"].is_null(), "{power}");
        assert_eq!(
            power["inherits"],
            json!(["diff_pair_width", "diff_pair_gap"]),
            "{power}"
        );

        assert_eq!(class("Default")["missing_fields"], json!([]));
    }

    /// Changing one value of a project KiCad wrote changes that value and
    /// nothing else: every other setting, class and pattern is as KiCad left
    /// it, and the board keeps its bytes.
    #[tokio::test]
    async fn updating_a_kicad_written_project_changes_only_the_value_named() {
        let (_dir, board) = kicad_fixture();
        let before = project_json(&board);
        let board_bytes = std::fs::read(&board).unwrap();

        let handler = served_handler().await;
        let result = served(
            &handler,
            "create_netclass",
            &board,
            json!({ "name": "USB", "diff_pair_gap": 0.12 }),
        )
        .await;
        assert!(!result.is_error, "{}", text_of(&result));

        let mut after = project_json(&board);
        let usb = after["net_settings"]["classes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["name"] == "USB")
            .unwrap();
        assert_eq!(usb["diff_pair_gap"], json!(0.12), "{usb}");
        usb["diff_pair_gap"] = json!(0.15);
        assert_eq!(after, before);
        assert_eq!(std::fs::read(&board).unwrap(), board_bytes);
    }

    /// Membership is a netclass_patterns entry keyed by the exact net name.
    #[tokio::test]
    async fn assign_net_adds_a_pattern_once_and_can_move_it() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;
        create(&board, json!({ "name": "LV" })).await;

        let first = assign(&board, "GND", "HV").await;
        assert!(!first.is_error, "{}", text_of(&first));
        let pro = project_json(&board);
        let patterns = pro["net_settings"]["netclass_patterns"].as_array().unwrap();
        assert_eq!(patterns.len(), 1);
        assert_eq!(patterns[0]["netclass"], json!("HV"));
        assert_eq!(patterns[0]["pattern"], json!("GND"));

        // Idempotent.
        let again = assign(&board, "GND", "HV").await;
        let body: serde_json::Value = serde_json::from_str(&text_of(&again)).unwrap();
        assert_eq!(body["already_assigned"], json!(true));
        let pro = project_json(&board);
        assert_eq!(
            pro["net_settings"]["netclass_patterns"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // Reassigning moves the one entry rather than adding a second.
        let moved = assign(&board, "GND", "LV").await;
        let body: serde_json::Value = serde_json::from_str(&text_of(&moved)).unwrap();
        assert_eq!(body["previous_class"], json!("HV"), "{body}");
        let pro = project_json(&board);
        let patterns = pro["net_settings"]["netclass_patterns"].as_array().unwrap();
        assert_eq!(patterns.len(), 1);
        assert_eq!(patterns[0]["netclass"], json!("LV"));

        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    /// A board whose nets are named the way KiCad 10 writes them: in place, on
    /// the items themselves, with no top-level net table anywhere.
    ///
    /// This shape is the whole point of the fixture. A board carrying the
    /// pre-10 `(net 1 "GND")` table would pass even a collector that only
    /// scans direct children of `(kicad_pcb …)` — and that collector reports
    /// zero nets on every board KiCad 10 saves.
    fn fixture_with_nets(nets: &[&str]) -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, board) = fixture(true);
        let mut text = String::from("(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n");
        text.push_str("\t(footprint \"R_0402\"\n\t\t(layer \"F.Cu\")\n");
        for (i, n) in nets.iter().enumerate() {
            text.push_str(&format!(
                "\t\t(pad \"{}\" smd roundrect\n\t\t\t(at {} 0)\n\t\t\t(net \"{}\")\n\t\t)\n",
                i + 1,
                i,
                n
            ));
        }
        text.push_str("\t)\n");
        // The same nets appear again on copper — KiCad repeats the reference on
        // every item, and a collector that counts occurrences over-reports.
        for n in nets {
            text.push_str(&format!(
                "\t(segment (start 0 0) (end 1 0) (width 0.2) (layer \"F.Cu\") (net \"{n}\"))\n"
            ));
        }
        text.push_str(")\n");
        std::fs::write(&board, text).unwrap();
        (dir, board)
    }

    async fn get_classes(board: &std::path::Path) -> serde_json::Value {
        let result =
            handle_get_netclasses(&json!({ "board": board.to_str().unwrap() }), &test_ctx())
                .await
                .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));
        serde_json::from_str(&text_of(&result)).unwrap()
    }

    #[test]
    fn wildcards_match_the_way_kicad_documents_them() {
        // An exact pattern — what assign_net_to_class writes.
        assert!(wildcard_matches("GND", "GND"));
        assert!(!wildcard_matches("GND", "GNDA"));
        // `*` spans any run, including none.
        assert!(wildcard_matches("HV_*", "HV_IN"));
        assert!(wildcard_matches("HV_*", "HV_"));
        assert!(!wildcard_matches("HV_*", "LV_IN"));
        assert!(wildcard_matches("*", "anything"));
        assert!(wildcard_matches("/Power/*", "/Power/VBUS"));
        // `?` is exactly one character.
        assert!(wildcard_matches("D?", "D0"));
        assert!(!wildcard_matches("D?", "D"));
        assert!(!wildcard_matches("D?", "D12"));
        // Backtracking: the first `*` must give characters back.
        assert!(wildcard_matches("*_P", "USB_D_P"));
        assert!(!wildcard_matches("*_P", "USB_D_N"));
        // A run of stars must not blow up or mis-answer.
        assert!(wildcard_matches("**a**", "xxaxx"));
    }

    /// The read path is the whole point of #222: what a class holds must be
    /// visible before create_netclass overwrites part of it.
    #[tokio::test]
    async fn get_netclasses_reports_settings_patterns_and_matching_nets() {
        let (_dir, board) = fixture_with_nets(&["GND", "HV_IN", "HV_OUT"]);
        create(&board, json!({ "name": "HV", "clearance": 0.5 })).await;
        assign(&board, "GND", "HV").await;

        let body = get_classes(&board).await;
        assert_eq!(body["count"], json!(1));
        let hv = &body["netclasses"][0];
        assert_eq!(hv["name"], json!("HV"));
        assert_eq!(hv["clearance"], json!(0.5));
        // Values the caller never named are reported from the file, not echoed
        // back from the arguments — the gap that made #220 unreviewable.
        assert_eq!(hv["trace_width"], json!(0.25));
        assert_eq!(hv["patterns"], json!(["GND"]));
        assert_eq!(hv["matched_nets"], json!(["GND"]));
        assert_eq!(hv["is_default"], json!(false));
        // Each net is named on a pad *and* on a segment; they are one net each.
        assert_eq!(body["nets_on_board"], json!(3));
    }

    /// The regression this tool would otherwise ship with: KiCad 10 writes no
    /// top-level net table, so reading nets as direct children of
    /// `(kicad_pcb …)` finds nothing and every pattern silently matches
    /// nothing — a plausible-looking empty answer on every current board.
    #[tokio::test]
    async fn nets_named_in_place_are_found_on_a_kicad_10_board() {
        let (_dir, board) = fixture_with_nets(&["GND", "HV_IN"]);
        // No net table at all, the way KiCad 10 saves.
        let text = std::fs::read_to_string(&board).unwrap();
        let tree = copperpour_sexp::parse_sexp(&text).unwrap();
        assert_eq!(
            tree.find_all("net").len(),
            0,
            "fixture must not carry a top-level net table"
        );

        create(&board, json!({ "name": "HV" })).await;
        assign(&board, "HV_IN", "HV").await;

        let body = get_classes(&board).await;
        assert_eq!(body["nets_on_board"], json!(2));
        assert_eq!(body["netclasses"][0]["matched_nets"], json!(["HV_IN"]));
    }

    /// The pre-10 shape must keep working: there the name follows a numeric id,
    /// and the same net is repeated as a bare `(net 1)` on every item.
    #[tokio::test]
    async fn the_pre_kicad_10_net_table_still_resolves() {
        let (_dir, board) = fixture(true);
        std::fs::write(
            &board,
            "(kicad_pcb\n\t(version 20250610)\n\t(generator \"pcbnew\")\n\
             \t(net 0 \"\")\n\t(net 1 \"GND\")\n\t(net 2 \"HV_IN\")\n\
             \t(segment (start 0 0) (end 1 0) (net 1))\n)\n",
        )
        .unwrap();
        create(&board, json!({ "name": "HV" })).await;
        assign(&board, "HV_IN", "HV").await;

        let body = get_classes(&board).await;
        // Net 0 is the unconnected pseudo-net and is not a net a user has.
        assert_eq!(body["nets_on_board"], json!(2));
        assert_eq!(body["netclasses"][0]["matched_nets"], json!(["HV_IN"]));
    }

    /// A wildcard pattern is the case a per-net lookup cannot answer: one
    /// class matches many nets, and nothing in the project file lists them.
    #[tokio::test]
    async fn a_wildcard_pattern_resolves_against_the_board_nets() {
        let (_dir, board) = fixture_with_nets(&["HV_IN", "HV_OUT", "GND"]);
        create(&board, json!({ "name": "HV" })).await;
        // assign_net_to_class only writes exact names, so write the wildcard
        // the way a user's KiCad dialog would.
        let pro = board.with_extension("kicad_pro");
        let mut settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
        settings["net_settings"]["netclass_patterns"] =
            json!([{ "pattern": "HV_*", "netclass": "HV" }]);
        std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        assert_eq!(
            body["netclasses"][0]["matched_nets"],
            json!(["HV_IN", "HV_OUT"])
        );
    }

    /// A net may sit in several classes at once — KiCad aggregates them by
    /// priority. Reporting a single winning class per net would be a fiction.
    #[tokio::test]
    async fn one_net_can_belong_to_several_classes() {
        let (_dir, board) = fixture_with_nets(&["USB_DP"]);
        create(&board, json!({ "name": "HighSpeed" })).await;
        create(&board, json!({ "name": "Wide" })).await;
        let pro = board.with_extension("kicad_pro");
        let mut settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
        settings["net_settings"]["netclass_patterns"] = json!([
            { "pattern": "USB_*", "netclass": "HighSpeed" },
            { "pattern": "*_DP",  "netclass": "Wide" },
        ]);
        std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        for class in body["netclasses"].as_array().unwrap() {
            assert_eq!(
                class["matched_nets"],
                json!(["USB_DP"]),
                "both classes claim the net: {class}"
            );
        }
    }

    /// A key absent from a named class is inheritance, not an unset value:
    /// KiCad fills it from the Default at load. Reporting the raw absence as
    /// null told a caller a class had no clearance when it had the Default's,
    /// which is exactly what this tool exists to prevent (#326).
    #[tokio::test]
    async fn get_netclasses_reports_inherited_settings_as_inherited() {
        let (_dir, board) = fixture(true);
        let pro_path = board.with_extension("kicad_pro");
        let mut settings = project_json(&board);
        settings["net_settings"] = json!({
            "classes": [
                { "name": "Default", "clearance": 0.3, "track_width": 0.2,
                  "via_diameter": 0.6, "via_drill": 0.3, "wire_width": 6 },
                { "name": "HV", "clearance": 0.9 }
            ],
            "netclass_patterns": []
        });
        std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        let hv = body["netclasses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "HV")
            .unwrap()
            .clone();
        assert_eq!(hv["clearance"], json!(0.9), "its own value: {hv}");
        assert_eq!(hv["trace_width"], json!(0.2), "resolved from Default: {hv}");
        assert_eq!(
            hv["inherits"],
            json!(["trace_width", "via_drill", "via_diameter"]),
            "{hv}"
        );
    }

    /// The Default is the root of that inheritance and nothing backfills it,
    /// so a key missing here is missing project-wide, with no ERC violation
    /// and no visible error in KiCad. Naming it is the only way a caller finds
    /// out before the junction dots stop working.
    #[tokio::test]
    async fn get_netclasses_names_what_an_incomplete_default_cannot_resolve() {
        let (_dir, board) = fixture(true);
        let pro_path = board.with_extension("kicad_pro");
        let mut settings = project_json(&board);
        settings["net_settings"] = json!({
            "classes": [{ "name": "Default", "clearance": 0.2, "track_width": 0.25,
                          "via_drill": 0.4, "via_diameter": 0.8 }],
            "netclass_patterns": []
        });
        std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        let default = body["netclasses"][0].clone();
        let missing = default["missing_fields"].as_array().unwrap();
        assert!(missing.contains(&json!("wire_width")), "{default}");
        assert!(!missing.contains(&json!("clearance")), "{default}");
        assert!(
            default["note"]
                .as_str()
                .unwrap_or_default()
                .contains("Default"),
            "{default}"
        );
    }

    /// #777: a class's own differential-pair value is reported as its own, and
    /// one it omits as the Default's, named in `inherits` — except the via
    /// gap, which KiCad never takes from the Default, so it is null.
    #[tokio::test]
    async fn get_netclasses_reports_differential_pair_settings_as_kicad_resolves_them() {
        let (_dir, board) = fixture(true);
        let pro_path = board.with_extension("kicad_pro");
        let mut settings = project_json(&board);
        let mut default = kicad_default_class();
        default["name"] = json!("Default");
        default["diff_pair_via_gap"] = json!(0.3);
        settings["net_settings"] = json!({
            "classes": [
                default,
                { "name": "USB", "priority": -1, "diff_pair_gap": 0.15 },
                { "name": "LVDS", "priority": -1, "diff_pair_via_gap": 0.35 }
            ],
            "netclass_patterns": []
        });
        std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        let class = |name: &str| {
            body["netclasses"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == name)
                .unwrap()
                .clone()
        };
        let usb = class("USB");
        assert_eq!(usb["diff_pair_gap"], json!(0.15), "its own: {usb}");
        assert_eq!(usb["diff_pair_width"], json!(0.2), "the Default's: {usb}");
        assert!(usb["diff_pair_via_gap"].is_null(), "never inherited: {usb}");
        let inherits = usb["inherits"].as_array().unwrap();
        assert!(inherits.contains(&json!("diff_pair_width")), "{usb}");
        assert!(!inherits.contains(&json!("diff_pair_gap")), "{usb}");
        assert!(!inherits.contains(&json!("diff_pair_via_gap")), "{usb}");

        let lvds = class("LVDS");
        assert_eq!(lvds["diff_pair_via_gap"], json!(0.35), "its own: {lvds}");
        assert_eq!(lvds["diff_pair_gap"], json!(0.25), "the Default's: {lvds}");
        assert_eq!(
            lvds["inherits"],
            json!([
                "clearance",
                "trace_width",
                "via_drill",
                "via_diameter",
                "diff_pair_width",
                "diff_pair_gap"
            ]),
            "everything but its own via gap: {lvds}"
        );

        let default = class("Default");
        assert_eq!(default["diff_pair_via_gap"], json!(0.3), "{default}");
        assert_eq!(default["missing_fields"], json!([]), "{default}");
    }

    /// With the Default missing a differential-pair setting, nothing resolves
    /// it: the Default names it missing and a class omitting it reports null,
    /// not a value this tool made up.
    #[tokio::test]
    async fn an_unresolved_differential_pair_setting_is_named_missing_not_invented() {
        let (_dir, board) = fixture(true);
        let pro_path = board.with_extension("kicad_pro");
        let mut settings = project_json(&board);
        let mut default = kicad_default_class();
        default["name"] = json!("Default");
        default.as_object_mut().unwrap().remove("diff_pair_gap");
        settings["net_settings"] = json!({
            "classes": [default, { "name": "USB", "priority": -1 }],
            "netclass_patterns": []
        });
        std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        let default = body["netclasses"][0].clone();
        assert_eq!(
            default["missing_fields"],
            json!(["diff_pair_gap"]),
            "{default}"
        );
        let usb = body["netclasses"][1].clone();
        assert!(
            usb.get("diff_pair_gap").is_some_and(|v| v.is_null()),
            "reported, as null: {usb}"
        );
        assert!(
            !usb["inherits"]
                .as_array()
                .unwrap()
                .contains(&json!("diff_pair_gap")),
            "{usb}"
        );
    }

    /// A pattern naming a class that does not exist does nothing in KiCad and
    /// is invisible in its dialog. It is exactly what a read tool is for.
    #[tokio::test]
    async fn a_pattern_naming_no_class_is_reported_as_an_orphan() {
        let (_dir, board) = fixture_with_nets(&["GND"]);
        create(&board, json!({ "name": "HV" })).await;
        let pro = board.with_extension("kicad_pro");
        let mut settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
        settings["net_settings"]["netclass_patterns"] =
            json!([{ "pattern": "GND", "netclass": "Vanished" }]);
        std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        assert_eq!(body["orphan_patterns"][0]["netclass"], json!("Vanished"));
        assert_eq!(body["netclasses"][0]["matched_nets"], json!([]));
    }

    /// A pattern whose class exists but fits no net governs nothing, and
    /// KiCad's dialog shows it beside the ones that work. Subtracting
    /// `matched_nets` from `patterns` by hand does not even say which pattern
    /// is idle, so the tool names it — once, and never the orphan too.
    #[tokio::test]
    async fn a_pattern_fitting_no_net_is_reported_as_unmatched() {
        let (_dir, board) = fixture_with_nets(&["GND", "HV_IN"]);
        create(&board, json!({ "name": "HV" })).await;
        let pro = board.with_extension("kicad_pro");
        let mut settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
        settings["net_settings"]["netclass_patterns"] = json!([
            { "pattern": "HV_*", "netclass": "HV" },
            { "pattern": "LV_*", "netclass": "HV" },
            { "pattern": "GND",  "netclass": "Vanished" },
        ]);
        std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        assert_eq!(
            body["unmatched_patterns"],
            json!([{ "pattern": "LV_*", "netclass": "HV" }]),
            "{body}"
        );
        assert_eq!(body["orphan_patterns"][0]["netclass"], json!("Vanished"));
        assert_eq!(body["netclasses"][0]["matched_nets"], json!(["HV_IN"]));
        assert_eq!(body["sources"]["unmatched_patterns"], json!("derived"));
    }

    /// With no readable board there is no net to fit, and an empty list would
    /// claim every pattern matched. The field is null, and `nets_source` says
    /// why.
    #[tokio::test]
    async fn unmatched_patterns_is_unknown_without_a_readable_board() {
        let (_dir, board) = fixture_with_nets(&["GND"]);
        create(&board, json!({ "name": "HV" })).await;
        assign(&board, "GND", "HV").await;
        std::fs::write(&board, "(kicad_pcb (version 20260206").unwrap();

        let body = get_classes(&board).await;
        assert!(body["unmatched_patterns"].is_null(), "{body}");
        assert_eq!(body["sources"]["unmatched_patterns"], json!("unavailable"));
        assert_eq!(body["nets_on_board"], json!(0));
        assert!(
            body["nets_source"]
                .as_str()
                .unwrap_or_default()
                .contains("nets unavailable"),
            "{body}"
        );
    }

    /// Default is KiCad's fallback and its clearance explains DRC results no
    /// explicit class accounts for, so it is reported and marked.
    #[tokio::test]
    async fn the_default_class_is_reported_and_marked() {
        let (_dir, board) = fixture_with_nets(&["GND"]);
        let pro = board.with_extension("kicad_pro");
        let mut settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
        settings["net_settings"] = json!({
            "classes": [{ "name": "Default", "clearance": 0.2, "track_width": 0.25,
                          "priority": i32::MAX }],
            "netclass_patterns": []
        });
        std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        let body = get_classes(&board).await;
        assert_eq!(body["netclasses"][0]["is_default"], json!(true));
        assert_eq!(body["netclasses"][0]["priority"], json!(i32::MAX));
    }

    /// Reading must not write. The project file is byte-identical afterwards —
    /// #220's second half was create_netclass rewriting it for a no-op call.
    #[tokio::test]
    async fn reading_leaves_both_files_untouched() {
        let (_dir, board) = fixture_with_nets(&["GND"]);
        create(&board, json!({ "name": "HV" })).await;
        let pro = board.with_extension("kicad_pro");
        let before_pro = std::fs::read_to_string(&pro).unwrap();
        let before_board = std::fs::read_to_string(&board).unwrap();

        get_classes(&board).await;

        assert_eq!(std::fs::read_to_string(&pro).unwrap(), before_pro);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before_board);
    }

    /// Without a project file there are no netclasses to read, and the refusal
    /// must say where they actually live.
    #[tokio::test]
    async fn reading_without_a_project_file_refuses_with_the_reason() {
        let (_dir, board) = fixture(false);
        let result =
            handle_get_netclasses(&json!({ "board": board.to_str().unwrap() }), &test_ctx())
                .await
                .unwrap();
        assert!(result.is_error);
        assert!(
            text_of(&result).contains("kicad_pro"),
            "{}",
            text_of(&result)
        );
    }

    #[tokio::test]
    async fn netclass_tools_report_missing_project_through_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("demo.kicad_pcb");
        let original = include_bytes!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");
        std::fs::write(&board, original).unwrap();
        let project = board.with_extension("kicad_pro");
        let handler = served_handler().await;
        for (tool, args) in [
            ("create_netclass", json!({"name":"HV"})),
            ("get_netclasses", json!({"board_source":"saved"})),
            (
                "assign_net_to_class",
                json!({"net_name":"GND","netclass":"HV"}),
            ),
            ("delete_netclass", json!({"name":"HV"})),
        ] {
            let result = served(&handler, tool, &board, args).await;
            assert!(result.is_error, "{tool}");
            let text = text_of(&result);
            let body: serde_json::Value =
                serde_json::from_str(&text).unwrap_or_else(|_| panic!("{tool}: {text}"));
            assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
            let expected_path = copperpour_sexp::paths::display_path(&project);
            assert_eq!(body["error"]["path"], expected_path, "{tool}");
            assert_eq!(body["error"]["absolute_path"], expected_path, "{tool}");
            assert_eq!(
                body["message"],
                format!(
                    "No project file at {} — net classes live in the .kicad_pro since KiCad 7, \
                 and a class written anywhere else is never read. Create the project \
                 (KiCad: File > Save a Copy, or place the board inside a project) and retry.",
                    project.display()
                ),
                "{tool}"
            );
            assert_eq!(std::fs::read(&board).unwrap(), original);
            assert!(!project.exists(), "{tool}");
        }
    }

    #[tokio::test]
    async fn netclass_tools_report_stale_targets_through_dispatch() {
        let (_dir, board) = kicad_fixture();
        let original = std::fs::read(&board).unwrap();
        let project = board.with_extension("kicad_pro");
        let before = std::fs::read(&project).unwrap();
        let handler = served_handler().await;
        for (tool, args, target, message) in [
            (
                "assign_net_to_class",
                json!({"net_name":"GND","netclass":"NOPE"}),
                "netclass NOPE",
                format!("Netclass 'NOPE' not found in {} — available: Default, Power, USB. Create it with create_netclass.", project.display()),
            ),
            (
                "delete_netclass",
                json!({"name":"NOPE"}),
                "netclass NOPE",
                format!("Netclass 'NOPE' not found in {} — available: Default, Power, USB.", project.display()),
            ),
            (
                "delete_netclass",
                json!({"pattern":"VCC"}),
                "pattern VCC",
                format!("Pattern 'VCC' not found in {} — patterns: USB_DP.", project.display()),
            ),
            (
                "delete_netclass",
                json!({"pattern":"USB_DP","netclass":"Power"}),
                "pattern USB_DP on netclass Power",
                format!("Pattern 'USB_DP' is not assigned to 'Power' in {} — it is assigned to: USB.", project.display()),
            ),
        ] {
            let result = served(&handler, tool, &board, args).await;
            assert!(result.is_error, "{target}");
            let text = text_of(&result);
            let body: serde_json::Value =
                serde_json::from_str(&text).unwrap_or_else(|_| panic!("{tool}: {text}"));
            assert_eq!(body, json!({
                "message": message,
                "error":{"kind":"stale_target","target":target,"reason":message}
            }), "{tool}");
            assert_eq!(std::fs::read(&project).unwrap(), before, "{target}");
            assert_eq!(std::fs::read(&board).unwrap(), original, "{target}");
        }
    }

    #[tokio::test]
    async fn assign_netclass_preserves_kind_for_unreadable_class_inventory() {
        let (_dir, board) = kicad_fixture();
        let original = std::fs::read(&board).unwrap();
        let project = board.with_extension("kicad_pro");
        let mut invalid_settings = project_json(&board);
        invalid_settings["net_settings"] = json!([]);
        let mut invalid_classes = project_json(&board);
        invalid_classes["net_settings"]["classes"] = json!({});
        let handler = served_handler().await;
        for (settings, kind) in [
            (json!([]), "handler_error"),
            (invalid_settings, "handler_error"),
            (invalid_classes, "handler_error"),
            (json!({}), "stale_target"),
            (json!({"net_settings":null}), "stale_target"),
            (json!({"net_settings":{"classes":null}}), "stale_target"),
        ] {
            let before = serde_json::to_vec(&settings).unwrap();
            std::fs::write(&project, &before).unwrap();
            let result = served(
                &handler,
                "assign_net_to_class",
                &board,
                json!({"net_name":"GND","netclass":"NOPE"}),
            )
            .await;
            assert!(result.is_error, "{settings}");
            let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], kind, "{settings}: {body}");
            let message = format!(
                "Netclass 'NOPE' not found in {} — available: (none). Create it with create_netclass.",
                project.display()
            );
            assert_eq!(body["message"], message);
            assert_eq!(body["error"]["reason"], message);
            if kind == "stale_target" {
                assert_eq!(body["error"]["target"], "netclass NOPE");
            }
            assert_eq!(std::fs::read(&project).unwrap(), before);
            assert_eq!(std::fs::read(&board).unwrap(), original);
        }
    }

    /// A project with no net_settings at all is a normal new project, not an
    /// error — it simply has no classes yet.
    #[tokio::test]
    async fn a_project_without_net_settings_reads_as_empty() {
        let (_dir, board) = fixture_with_nets(&["GND"]);
        let body = get_classes(&board).await;
        assert_eq!(body["count"], json!(0));
        assert_eq!(body["netclasses"], json!([]));
        assert_eq!(body["nets_on_board"], json!(1));
    }

    /// Assigning to a class that doesn't exist names the ones that do.
    #[tokio::test]
    async fn assign_net_to_a_missing_class_errors_naming_the_available_ones() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;
        let result = assign(&board, "GND", "NOPE").await;
        assert!(result.is_error);
        let msg = text_of(&result);
        assert!(msg.contains("HV"), "{msg}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    async fn delete(board: &std::path::Path, args: serde_json::Value) -> CallToolResult {
        let mut args = args;
        args["board"] = json!(board.to_str().unwrap());
        handle_delete_netclass(&args, &test_ctx()).await.unwrap()
    }

    /// The project file with `net_settings[key]` replaced, as a hand edit or
    /// another program leaves it.
    fn put_net_setting(board: &std::path::Path, key: &str, value: serde_json::Value) {
        let pro = board.with_extension("kicad_pro");
        let mut settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pro).unwrap()).unwrap();
        settings["net_settings"][key] = value;
        std::fs::write(&pro, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
    }

    fn read_project(board: &std::path::Path) -> String {
        std::fs::read_to_string(board.with_extension("kicad_pro")).unwrap()
    }

    /// Board Setup's delete: the class goes and its patterns name the Default
    /// instead, so none is left an orphan. Another class, its pattern and the
    /// board are untouched.
    #[tokio::test]
    async fn deleting_a_class_moves_its_patterns_to_the_default() {
        let (_dir, board) = fixture_with_nets(&["GND", "P5V", "VCC"]);
        let board_before = std::fs::read_to_string(&board).unwrap();
        for name in ["Default", "HV", "LV"] {
            create(&board, json!({ "name": name })).await;
        }
        assign(&board, "GND", "HV").await;
        assign(&board, "P5V", "HV").await;
        assign(&board, "VCC", "LV").await;

        let result = delete(&board, json!({ "name": "HV" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["deleted_netclass"], json!("HV"));
        assert_eq!(body["patterns_moved_to_default"], json!(["GND", "P5V"]));
        assert_eq!(body["label_assigned_nets"], json!([]));

        let pro = project_json(&board);
        let names: Vec<&str> = pro["net_settings"]["classes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        assert_eq!(names, ["Default", "LV"]);
        assert_eq!(
            pro["net_settings"]["netclass_patterns"],
            json!([
                { "netclass": "Default", "pattern": "GND" },
                { "netclass": "Default", "pattern": "P5V" },
                { "netclass": "LV", "pattern": "VCC" }
            ])
        );

        let read = get_classes(&board).await;
        assert_eq!(read["orphan_patterns"], json!([]), "{read}");
        assert_eq!(read["netclasses"][1]["name"], json!("LV"));
        assert_eq!(read["netclasses"][1]["matched_nets"], json!(["VCC"]));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), board_before);
    }

    /// Board Setup refuses the Default with this message, and so does the
    /// tool, before it reads anything.
    #[tokio::test]
    async fn the_default_class_cannot_be_deleted() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "Default" })).await;
        let before = read_project(&board);

        let result = delete(&board, json!({ "name": "Default" })).await;
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        assert!(
            text_of(&result).contains("The default net class is required"),
            "{}",
            text_of(&result)
        );
        assert_eq!(read_project(&board), before);
    }

    #[tokio::test]
    async fn deleting_a_missing_class_names_the_ones_there_are() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;
        let before = read_project(&board);

        let result = delete(&board, json!({ "name": "NOPE" })).await;
        assert!(result.is_error);
        assert!(text_of(&result).contains("HV"), "{}", text_of(&result));
        assert_eq!(read_project(&board), before);
    }

    /// A netclass label keeps a deleted class's name in effect. The nets
    /// eeschema's cache gives the class are reported, and the cache, which
    /// eeschema rebuilds from the labels, is left as it is.
    #[tokio::test]
    async fn label_assignments_to_a_deleted_class_are_reported_and_left_alone() {
        let (_dir, board) = fixture(true);
        for name in ["Default", "HV", "LV"] {
            create(&board, json!({ "name": name })).await;
        }
        // `/OLD` is a net_settings schema 3 entry, one class as a string.
        let assignments = json!({
            "/SIG": ["HV"],
            "/BUS0": ["HV", "LV"],
            "/OTHER": ["LV"],
            "/OLD": "HV"
        });
        put_net_setting(&board, "netclass_assignments", assignments.clone());

        let result = delete(&board, json!({ "name": "HV" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(
            body["label_assigned_nets"],
            json!(["/BUS0", "/OLD", "/SIG"])
        );
        assert!(body["note"].as_str().unwrap().contains("run_erc"), "{body}");
        assert_eq!(
            project_json(&board)["net_settings"]["netclass_assignments"],
            assignments
        );
    }

    /// A pattern goes by its exact text: a wildcard beside it that also fits
    /// the name stays, and so does the class.
    #[tokio::test]
    async fn deleting_a_pattern_removes_that_entry_alone() {
        let (_dir, board) = fixture_with_nets(&["GND", "GND_A"]);
        for name in ["Default", "HV"] {
            create(&board, json!({ "name": name })).await;
        }
        put_net_setting(
            &board,
            "netclass_patterns",
            json!([
                { "netclass": "HV", "pattern": "GND" },
                { "netclass": "HV", "pattern": "GND*" }
            ]),
        );

        let result = delete(&board, json!({ "pattern": "GND" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["deleted_pattern"], json!("GND"));
        assert_eq!(body["netclass"], json!("HV"));

        let read = get_classes(&board).await;
        assert_eq!(read["netclasses"][1]["name"], json!("HV"));
        assert_eq!(read["netclasses"][1]["patterns"], json!(["GND*"]));
        assert_eq!(
            read["netclasses"][1]["matched_nets"],
            json!(["GND", "GND_A"])
        );
        assert_eq!(read["orphan_patterns"], json!([]));
    }

    /// The same text held by two classes is two entries: without netclass the
    /// tool cannot tell which goes, and with it only that class's goes.
    #[tokio::test]
    async fn a_pattern_two_classes_hold_needs_netclass() {
        let (_dir, board) = fixture(true);
        for name in ["Default", "HV", "LV"] {
            create(&board, json!({ "name": name })).await;
        }
        put_net_setting(
            &board,
            "netclass_patterns",
            json!([
                { "netclass": "HV", "pattern": "GND" },
                { "netclass": "LV", "pattern": "GND" }
            ]),
        );
        let before = read_project(&board);

        let ambiguous = delete(&board, json!({ "pattern": "GND" })).await;
        assert_eq!(
            crate::mcp::error::extract_error_kind(&ambiguous).as_deref(),
            Some("ambiguous_target")
        );
        let body: serde_json::Value = serde_json::from_str(&text_of(&ambiguous)).unwrap();
        assert_eq!(body["error"]["candidates"], json!(["HV", "LV"]), "{body}");
        let elsewhere = delete(&board, json!({ "pattern": "GND", "netclass": "Power" })).await;
        assert!(elsewhere.is_error);
        assert!(
            text_of(&elsewhere).contains("HV, LV"),
            "{}",
            text_of(&elsewhere)
        );
        assert_eq!(read_project(&board), before);

        let result = delete(&board, json!({ "pattern": "GND", "netclass": "LV" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(
            project_json(&board)["net_settings"]["netclass_patterns"],
            json!([{ "netclass": "HV", "pattern": "GND" }])
        );
    }

    /// A pattern naming a class that does not exist is what get_netclasses
    /// reports as an orphan; deleting it leaves none.
    #[tokio::test]
    async fn an_orphan_pattern_can_be_deleted() {
        let (_dir, board) = fixture_with_nets(&["GND"]);
        create(&board, json!({ "name": "Default" })).await;
        put_net_setting(
            &board,
            "netclass_patterns",
            json!([{ "netclass": "Vanished", "pattern": "GND" }]),
        );
        assert_eq!(
            get_classes(&board).await["orphan_patterns"][0]["netclass"],
            json!("Vanished")
        );

        let result = delete(&board, json!({ "pattern": "GND" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(get_classes(&board).await["orphan_patterns"], json!([]));
    }

    /// A pattern the file does not hold names the ones it does.
    #[tokio::test]
    async fn deleting_a_missing_pattern_names_the_ones_there_are() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;
        assign(&board, "GND", "HV").await;
        let before = read_project(&board);

        let result = delete(&board, json!({ "pattern": "VCC" })).await;
        assert!(result.is_error);
        assert!(text_of(&result).contains("GND"), "{}", text_of(&result));
        assert_eq!(read_project(&board), before);
    }

    /// One of name and pattern, and netclass only beside pattern; anything
    /// else is refused before the file is read.
    #[tokio::test]
    async fn name_and_pattern_are_given_one_at_a_time() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;
        assign(&board, "GND", "HV").await;
        let before = read_project(&board);

        for (args, field) in [
            (json!({}), "name"),
            (json!({ "name": "HV", "pattern": "GND" }), "pattern"),
            (json!({ "name": "HV", "netclass": "HV" }), "netclass"),
        ] {
            let result = delete(&board, args.clone()).await;
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("invalid_argument"),
                "{args}"
            );
            let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
            assert_eq!(body["error"]["field"], json!(field), "{args}");
        }
        assert_eq!(read_project(&board), before);
    }

    /// A moved pattern the Default already holds stays one entry, as Board
    /// Setup saves it, and so does a pattern the deleted class held twice.
    #[tokio::test]
    async fn a_moved_pattern_the_default_holds_is_kept_once() {
        let (_dir, board) = fixture(true);
        for name in ["Default", "HV"] {
            create(&board, json!({ "name": name })).await;
        }
        put_net_setting(
            &board,
            "netclass_patterns",
            json!([
                { "netclass": "Default", "pattern": "GND" },
                { "netclass": "HV", "pattern": "GND" },
                { "netclass": "HV", "pattern": "P5V" },
                { "netclass": "HV", "pattern": "P5V" }
            ]),
        );

        let result = delete(&board, json!({ "name": "HV" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["patterns_moved_to_default"], json!(["GND", "P5V"]));
        assert_eq!(
            project_json(&board)["net_settings"]["netclass_patterns"],
            json!([
                { "netclass": "Default", "pattern": "GND" },
                { "netclass": "Default", "pattern": "P5V" }
            ])
        );
    }

    /// Copies of one entry are one assignment to KiCad, and go together.
    #[tokio::test]
    async fn copies_of_one_pattern_go_together() {
        let (_dir, board) = fixture(true);
        create(&board, json!({ "name": "HV" })).await;
        put_net_setting(
            &board,
            "netclass_patterns",
            json!([
                { "netclass": "HV", "pattern": "GND" },
                { "netclass": "HV", "pattern": "GND" }
            ]),
        );

        let result = delete(&board, json!({ "pattern": "GND" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(
            project_json(&board)["net_settings"]["netclass_patterns"],
            json!([])
        );
    }

    /// No class or pattern list, absent or null as KiCad may leave it, holds
    /// nothing to delete: each call is refused and the file left alone.
    #[tokio::test]
    async fn a_project_without_classes_or_patterns_has_nothing_to_delete() {
        let (_dir, board) = fixture(true);
        let without = read_project(&board);
        for args in [json!({ "name": "HV" }), json!({ "pattern": "GND" })] {
            let result = delete(&board, args.clone()).await;
            assert!(result.is_error, "{args}");
            assert!(text_of(&result).contains("(none)"), "{}", text_of(&result));
            assert_eq!(read_project(&board), without, "{args}");
        }

        create(&board, json!({ "name": "HV" })).await;
        put_net_setting(&board, "classes", json!(null));
        put_net_setting(&board, "netclass_patterns", json!(null));
        let nulls = read_project(&board);
        for args in [json!({ "name": "HV" }), json!({ "pattern": "GND" })] {
            let result = delete(&board, args.clone()).await;
            assert!(result.is_error, "{args}");
            assert!(text_of(&result).contains("(none)"), "{}", text_of(&result));
            assert_eq!(read_project(&board), nulls, "{args}");
        }
    }

    /// Deleting a class of a project KiCad wrote removes that class and moves
    /// its pattern to the Default, and nothing else: every other setting,
    /// class and pattern is as KiCad left it, and the board keeps its bytes.
    #[tokio::test]
    async fn deleting_a_class_of_a_kicad_written_project_changes_only_that_class() {
        let (_dir, board) = kicad_fixture();
        let mut expected = project_json(&board);
        expected["net_settings"]["classes"]
            .as_array_mut()
            .unwrap()
            .retain(|c| c["name"] != "USB");
        expected["net_settings"]["netclass_patterns"] =
            json!([{ "netclass": "Default", "pattern": "USB_DP" }]);
        let board_bytes = std::fs::read(&board).unwrap();

        let handler = served_handler().await;
        let result = served(
            &handler,
            "delete_netclass",
            &board,
            json!({ "name": "USB" }),
        )
        .await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["patterns_moved_to_default"], json!(["USB_DP"]));

        assert_eq!(project_json(&board), expected);
        assert_eq!(std::fs::read(&board).unwrap(), board_bytes);
    }

    /// Without a project file there is no class to delete, and none is
    /// invented: the call is refused with the reason and nothing is written.
    #[tokio::test]
    async fn deleting_without_a_project_file_refuses_and_writes_nothing() {
        let (dir, board) = fixture(false);
        let result = delete(&board, json!({ "name": "HV" })).await;
        assert!(result.is_error, "{}", text_of(&result));
        assert!(
            text_of(&result).contains("No project file"),
            "{}",
            text_of(&result)
        );
        assert!(!board.with_extension("kicad_pro").exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

/// Zones must reference their net in the same shape the board uses — KiCad 10
/// by name, legacy by declared id. Both `add_copper_pour` here and `add_zone`
/// in `pcb_board.rs` used a string-offset id lookup that returned 0 on every
/// KiCad 10 board, silently attaching the pour to the unconnected pseudo-net
/// (#192).
#[cfg(test)]
mod zone_net_format_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    fn text_of(r: &CallToolResult) -> String {
        match r.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    /// KiCad 10 names nets on copper; there is no table and no ids.
    const KICAD_10: &str = "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(segment\n\t\t(start 10 10)\n\t\t(end 20 10)\n\t\t(width 0.2)\n\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t)\n)\n";
    /// Legacy: table at top level, items reference by id.
    const LEGACY: &str = "(kicad_pcb\n  (version 20240108)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n  (net 7 \"GND\")\n  (segment (start 10 10) (end 20 10) (width 0.2) (layer \"F.Cu\") (net 7))\n)\n";

    async fn pour(board: &str, net: &str) -> (CallToolResult, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, board).unwrap();
        let result = handle_add_copper_pour(
            &json!({
                "board": path.to_str().unwrap(), "net_name": net, "layer": "F.Cu",
                "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        (result, std::fs::read_to_string(&path).unwrap())
    }

    #[tokio::test]
    async fn a_kicad_10_zone_references_the_net_by_name() {
        let (result, after) = pour(KICAD_10, "GND").await;
        assert!(!result.is_error, "{}", text_of(&result));
        let zone_at = after.find("(zone").expect("zone written");
        let zone = &after[zone_at..];
        assert!(zone.contains("(net \"GND\")"), "{zone}");
        assert!(!zone.contains("(net 0)"), "{zone}");
        assert!(
            !zone.contains("net_name"),
            "no net_name token in KiCad 10: {zone}"
        );
        assert!(zone.contains("(layers \"F.Cu\")"), "plural layers: {zone}");
        // The #142 read helpers must see the pour on GND, not orphaned.
        let tree = copperpour_sexp::parse_sexp(&after).unwrap();
        assert!(copperpour_sexp::net::collect_net_keys(&tree).contains("GND"));
    }

    #[tokio::test]
    async fn a_legacy_zone_keeps_the_declared_id_and_net_name_pair() {
        let (result, after) = pour(LEGACY, "GND").await;
        assert!(!result.is_error, "{}", text_of(&result));
        let zone_at = after.find("(zone").expect("zone written");
        let zone = &after[zone_at..];
        assert!(zone.contains("(net 7) (net_name \"GND\")"), "{zone}");
        assert!(zone.contains("(layer \"F.Cu\")"), "singular layer: {zone}");
        assert!(copperpour_sexp::parse_sexp(&after).is_ok());
    }

    /// The old lookup fell back to 0 — the orphan. An unknown net on a legacy
    /// board must refuse and leave the file alone.
    #[tokio::test]
    async fn an_undeclared_net_on_a_legacy_board_is_refused_not_zeroed() {
        let (result, after) = pour(LEGACY, "PWR").await;
        assert!(result.is_error, "{}", text_of(&result));
        assert!(text_of(&result).contains("add_net"), "{}", text_of(&result));
        assert_eq!(after, LEGACY, "file must be untouched");
    }

    /// `add_copper_pour` is `add_zone` under an older name. They were two
    /// near-identical copies that had already drifted — `min_width` defaulted
    /// to 0.25 here and 0.2 there, and the #192 net-lookup bug had to be fixed
    /// in both — so the alias is asserted to carry the shared defaults.
    #[tokio::test]
    async fn the_alias_carries_add_zone_s_defaults_and_fallback_warning() {
        let (result, after) = pour(KICAD_10, "GND").await;
        assert!(!result.is_error, "{}", text_of(&result));

        let zone = &after[after.find("(zone").expect("zone written")..];
        assert!(
            zone.contains("(min_thickness 0.2)"),
            "the alias used to default min_width to 0.25: {zone}"
        );
        assert!(zone.contains("(connect_pads (clearance 0.2))"), "{zone}");

        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["source"], json!("file"));
        assert!(body["warning"]
            .as_str()
            .is_some_and(|w| w.contains("current Copperpour server session")));
    }

    /// The new arguments reach the alias too — it is the same handler, and a
    /// schema that advertised them on only one of the two would be a lie.
    #[tokio::test]
    async fn the_alias_accepts_the_new_zone_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, KICAD_10).unwrap();
        let result = handle_add_copper_pour(
            &json!({
                "board": path.to_str().unwrap(), "net_name": "GND", "layer": "F.Cu",
                "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ],
                "name": "pour", "priority": 1, "pad_connection": "none"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{}", text_of(&result));

        let after = std::fs::read_to_string(&path).unwrap();
        let zone = &after[after.find("(zone").expect("zone written")..];
        assert!(zone.contains("(name \"pour\")"), "{zone}");
        assert!(zone.contains("(priority 1)"), "{zone}");
        assert!(zone.contains("(connect_pads no (clearance"), "{zone}");
    }
}

/// `route_pad_to_pad` writes to the live board, so its pad positions must come
/// from there too (#700). The saved board is KiCad's own two-resistor fixture;
/// the mock KiCad holds the same board with R1 moved 10 mm and not saved.
#[cfg(test)]
mod route_pad_to_pad_tests {
    use super::*;
    use crate::tools::pcb_board::board_mock::{
        board_document, ctx_talking_to, spawn_kicad_holding_board,
    };
    use copperpour_ipc::gen::kiapi;
    use kiapi::common::types::DocumentSpecifier;
    use std::sync::{Arc, Mutex};

    const SAVED: &str = include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");

    /// Each board command the mock served, with the document it named.
    type Named = Arc<Mutex<Vec<(&'static str, Option<DocumentSpecifier>)>>>;
    /// The (start, end) of every track KiCad was asked to create.
    type Tracks = Arc<Mutex<Vec<((f64, f64), (f64, f64))>>>;

    pub(super) fn footprint(
        reference: &str,
        at: (f64, f64),
        pads: &[(&str, f64, f64)],
    ) -> prost_types::Any {
        let items = pads
            .iter()
            .map(|(number, x, y)| {
                copperpour_ipc::builders::pack_any(
                    &kiapi::board::types::Pad {
                        number: number.to_string(),
                        position: Some(copperpour_ipc::builders::vec2(*x, *y)),
                        ..Default::default()
                    },
                    "kiapi.board.types.Pad",
                )
            })
            .collect();
        copperpour_ipc::builders::pack_any(
            &kiapi::board::types::FootprintInstance {
                position: Some(copperpour_ipc::builders::vec2(at.0, at.1)),
                reference_field: Some(kiapi::board::types::Field {
                    name: "Reference".to_string(),
                    text: Some(kiapi::board::types::BoardText {
                        text: Some(kiapi::common::types::Text {
                            text: reference.to_string(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                definition: Some(kiapi::board::types::Footprint {
                    items,
                    ..Default::default()
                }),
                ..Default::default()
            },
            "kiapi.board.types.FootprintInstance",
        )
    }

    fn result_text(result: &CallToolResult) -> &str {
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text");
        };
        text
    }

    fn point_mm(v: &kiapi::common::types::Vector2) -> (f64, f64) {
        use copperpour_ipc::builders::nm_to_mm;
        (nm_to_mm(v.x_nm), nm_to_mm(v.y_nm))
    }

    /// A KiCad holding the board at `board_path` with `footprints` on it, recording the
    /// document each board command names and every track it creates.
    fn spawn_live_board(
        board_path: &Path,
        footprints: Vec<prost_types::Any>,
        named: Named,
        tracks: Tracks,
    ) -> crate::test_support::MockIpcServer {
        spawn_kicad_holding_board(board_path, move |command| {
            let bytes = command.value.as_slice();
            if command.type_url.ends_with("GetItems") {
                let request = kiapi::common::commands::GetItems::decode(bytes).unwrap();
                named
                    .lock()
                    .unwrap()
                    .push(("GetItems", request.header.and_then(|h| h.document)));
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: footprints.clone(),
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if command.type_url.ends_with("GetBoardEnabledLayers") {
                let request = kiapi::board::commands::GetBoardEnabledLayers::decode(bytes).unwrap();
                named
                    .lock()
                    .unwrap()
                    .push(("GetBoardEnabledLayers", request.board));
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::board::commands::BoardEnabledLayersResponse {
                        copper_layer_count: 2,
                        layers: vec![
                            kiapi::board::types::BoardLayer::BlFCu as i32,
                            kiapi::board::types::BoardLayer::BlBCu as i32,
                        ],
                    },
                    "kiapi.board.commands.BoardEnabledLayersResponse",
                ));
            }
            if command.type_url.ends_with("GetNets") {
                let request = kiapi::board::commands::GetNets::decode(bytes).unwrap();
                named.lock().unwrap().push(("GetNets", request.board));
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: vec![copperpour_ipc::builders::net("VCC", 1)],
                    },
                    "kiapi.board.commands.NetsResponse",
                ));
            }
            if command.type_url.ends_with("CreateItems") {
                let request = kiapi::common::commands::CreateItems::decode(bytes).unwrap();
                named
                    .lock()
                    .unwrap()
                    .push(("CreateItems", request.header.and_then(|h| h.document)));
                for item in &request.items {
                    let track = kiapi::board::types::Track::decode(item.value.as_slice()).unwrap();
                    tracks.lock().unwrap().push((
                        point_mm(track.start.as_ref().unwrap()),
                        point_mm(track.end.as_ref().unwrap()),
                    ));
                }
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::CreateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        created_items: request
                            .items
                            .into_iter()
                            .map(|item| kiapi::common::commands::ItemCreationResult {
                                status: Some(kiapi::common::commands::ItemStatus {
                                    code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                                    error_message: String::new(),
                                }),
                                item: Some(item),
                            })
                            .collect(),
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                ));
            }
            None
        })
    }

    /// R1 at (100, 60) live, R2 where the file has it. Pad positions are the
    /// file's local offsets (-0.5 / +0.5) added to each live anchor.
    pub(super) fn moved_r1() -> Vec<prost_types::Any> {
        vec![
            footprint(
                "R1",
                (100.0, 60.0),
                &[("1", 99.5, 60.0), ("2", 100.5, 60.0)],
            ),
            footprint(
                "R2",
                (110.0, 50.0),
                &[("1", 109.5, 50.0), ("2", 110.5, 50.0)],
            ),
        ]
    }

    fn route_args(board_path: &Path, pad1: &str) -> serde_json::Value {
        json!({
            "board": board_path, "net_name": "VCC",
            "ref1": "R1", "pad1": pad1, "ref2": "R2", "pad2": "2"
        })
    }

    fn saved_board() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let board_path = dir.path().join("specctra_two_resistors.kicad_pcb");
        std::fs::write(&board_path, SAVED).unwrap();
        (dir, board_path)
    }

    #[tokio::test]
    async fn routes_between_the_live_pads_not_the_saved_ones() {
        let (_dir, board_path) = saved_board();
        let (named, tracks) = (Named::default(), Tracks::default());
        let server = spawn_live_board(&board_path, moved_r1(), named.clone(), tracks.clone());
        let ctx = ctx_talking_to(server.address().to_string());

        let result = handle_route_pad_to_pad(&route_args(&board_path, "1"), &ctx)
            .await
            .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        // The L-bend the issue's save-then-route control produced on KiCad
        // 10.0.6: (99.5, 60) → (110.5, 60) → (110.5, 50). Without the save,
        // the start was the saved (99.5, 50), 10 mm from the live pad.
        assert_eq!(
            *tracks.lock().unwrap(),
            [
                ((99.5, 60.0), (110.5, 60.0)),
                ((110.5, 60.0), (110.5, 50.0))
            ]
        );
        let body: serde_json::Value = serde_json::from_str(result_text(&result)).unwrap();
        assert_eq!(body["source"], "ipc");
        assert_eq!(body["from"]["x"], 99.5);
        assert_eq!(body["from"]["y"], 60.0);
        assert_eq!(body["to"]["x"], 110.5);
        assert_eq!(body["to"]["y"], 50.0);

        // Both pads are read from, and both tracks written to, the document
        // KiCad resolved for this board, not a blank or re-selected one.
        let resolved = Some(board_document(&board_path.to_string_lossy()));
        assert_eq!(
            *named.lock().unwrap(),
            [
                ("GetBoardEnabledLayers", resolved.clone()),
                ("GetNets", resolved.clone()),
                ("GetItems", resolved.clone()),
                ("GetItems", resolved.clone()),
                ("GetNets", resolved.clone()),
                ("CreateItems", resolved),
            ]
        );
        assert_eq!(std::fs::read_to_string(&board_path).unwrap(), SAVED);
    }

    #[tokio::test]
    async fn a_footprint_only_in_the_saved_file_is_refused_without_copper() {
        let (_dir, board_path) = saved_board();
        let tracks = Tracks::default();
        let live = vec![footprint("R2", (110.0, 50.0), &[("2", 110.5, 50.0)])];
        let server = spawn_live_board(&board_path, live, Named::default(), tracks.clone());
        let ctx = ctx_talking_to(server.address().to_string());

        let result = handle_route_pad_to_pad(&route_args(&board_path, "1"), &ctx)
            .await
            .unwrap();

        assert!(result.is_error);
        assert!(
            result_text(&result).contains("Footprint 'R1' not found on the board open in KiCad"),
            "{:?}",
            result.content
        );
        assert!(tracks.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_missing_live_pad_is_refused_without_copper() {
        let (_dir, board_path) = saved_board();
        let tracks = Tracks::default();
        let server = spawn_live_board(&board_path, moved_r1(), Named::default(), tracks.clone());
        let ctx = ctx_talking_to(server.address().to_string());

        let result = handle_route_pad_to_pad(&route_args(&board_path, "9"), &ctx)
            .await
            .unwrap();

        assert!(result.is_error);
        assert!(
            result_text(&result).contains("Pad '9' not found on 'R1'"),
            "{:?}",
            result.content
        );
        assert!(tracks.lock().unwrap().is_empty());
    }
}

/// #312 end to end: the served `apply_specctra_ses` writes the candidate in
/// another directory, and its DRC still runs under the source project's
/// custom rules and netclasses.
#[cfg(all(test, unix))]
mod apply_specctra_ses_candidate_drc_tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::router::ToolRouter;
    use crate::tools::pcb_board::board_mock::{spawn_kicad_holding_items, ItemStore};
    use crate::tools::ServerConfig;
    use copperpour_ipc::gen::kiapi;
    use copperpour_ipc::{IpcEffectiveRoutingRules, IpcRoutingRules};
    use std::sync::{Arc, Mutex};

    const SAVED: &str = include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");
    const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";
    const SES: &str = r#"(session board
  (base_design board)
  (placement
    (resolution um 10)
    (component copperpour_image_R1 (place R1 1000000 -500000 front 0))
    (component copperpour_image_R2 (place R2 1100000 -500000 front 0))
  )
  (was_is)
  (routes
    (resolution um 10)
    (parser (host_cad KiCad) (host_version 10.0.5))
    (library_out
      (padstack copperpour_via_0001
        (shape (circle F.Cu 6000 0 0))
        (shape (circle B.Cu 6000 0 0))
        (attach off)
      )
    )
    (network_out
      (net GND
        (wire (path F.Cu 2500 995000 -500000 1050000 -500000 1050000 -510000))
        (via copperpour_via_0001 1050000 -510000 (net GND) (type protect))
      )
    )
  )
)"#;

    fn routing_rules() -> IpcEffectiveRoutingRules {
        ["GND", "VCC"]
            .into_iter()
            .map(|net| {
                (
                    net.to_string(),
                    IpcRoutingRules {
                        class_name: "Default".to_string(),
                        constituents: vec!["Default".to_string()],
                        track_width_mm: Some(0.25),
                        clearance_mm: Some(0.2),
                        via_diameter_mm: Some(0.6),
                        via_drill_mm: Some(0.3),
                    },
                )
            })
            .collect()
    }

    fn response_json(result: &CallToolResult) -> serde_json::Value {
        match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => {
                serde_json::from_str(text).expect("handler returned JSON text")
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    /// What one served `apply_specctra_ses` call returned and what kicad-cli
    /// was given.
    struct Applied {
        result: CallToolResult,
        body: serde_json::Value,
        /// The board path kicad-cli checked, and the rules beside it.
        checked: Option<std::path::PathBuf>,
        rules: Option<String>,
        writes: Vec<String>,
        candidate_written: bool,
    }

    #[derive(Clone, Copy)]
    enum ItemFailure {
        None,
        Create,
        Cleanup { acknowledge_drop: bool },
    }

    /// Serves `apply_specctra_ses` on a source project whose `.kicad_dru`
    /// holds `rules`, the candidate written in another directory, with
    /// `extra` merged into the arguments.
    async fn apply_in_project(rules: &str, extra: serde_json::Value) -> Applied {
        apply_with_item_failure(rules, extra, ItemFailure::None).await
    }

    async fn apply_with_item_failure(
        rules: &str,
        extra: serde_json::Value,
        failure: ItemFailure,
    ) -> Applied {
        apply_in_project_with_report_and_failure(
            rules,
            extra,
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            failure,
        )
        .await
    }

    async fn apply_in_project_with_report(
        rules: &str,
        extra: serde_json::Value,
        drc_report_json: &str,
    ) -> Applied {
        apply_in_project_with_report_and_failure(rules, extra, drc_report_json, ItemFailure::None)
            .await
    }

    async fn apply_in_project_with_report_and_failure(
        rules: &str,
        extra: serde_json::Value,
        drc_report_json: &str,
        failure: ItemFailure,
    ) -> Applied {
        apply_with_manifest_edit(rules, extra, drc_report_json, failure, |_| {}).await
    }

    /// Serves `apply_specctra_ses` as [`apply_in_project`] does, with `edit`
    /// applied to the exported reverse manifest first.
    async fn apply_with_manifest_edit(
        rules: &str,
        extra: serde_json::Value,
        drc_report_json: &str,
        failure: ItemFailure,
        edit: fn(&mut serde_json::Value),
    ) -> Applied {
        serve_with_manifest_edit(
            "apply_specctra_ses",
            rules,
            Some(rules),
            extra,
            drc_report_json,
            failure,
            edit,
            true,
        )
        .await
    }

    /// Serves `tool` (`plan_specctra_ses_import` or `apply_specctra_ses`) as
    /// [`apply_with_manifest_edit`] does, with the project's rules file
    /// replaced by `rules_at_call` (or removed, for `None`) after the export.
    /// With `schematic`, the project has a root schematic beside the board,
    /// so the canned empty parity array reads as a checked zero.
    #[allow(clippy::too_many_arguments)]
    async fn serve_with_manifest_edit(
        tool: &str,
        rules: &str,
        rules_at_call: Option<&str>,
        extra: serde_json::Value,
        drc_report_json: &str,
        failure: ItemFailure,
        edit: fn(&mut serde_json::Value),
        schematic: bool,
    ) -> Applied {
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let seen = tempfile::tempdir().unwrap();
        let board = project.path().join("board.kicad_pcb");
        std::fs::write(&board, SAVED).unwrap();
        std::fs::write(board.with_extension("kicad_dru"), rules).unwrap();
        std::fs::write(board.with_extension("kicad_pro"), "{}").unwrap();
        if schematic {
            // kicad-cli is a stub here: only the file's presence matters.
            std::fs::write(board.with_extension("kicad_sch"), "").unwrap();
        }
        let board = board.canonicalize().unwrap();
        let export = crate::specctra::export_dsn(&board, SAVED, &routing_rules()).unwrap();
        let manifest = elsewhere.path().join("board.dsn.copperpour.json");
        let ses = elsewhere.path().join("board.ses");
        let mut manifest_json: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
        edit(&mut manifest_json);
        std::fs::write(&manifest, manifest_json.to_string()).unwrap();
        std::fs::write(&ses, SES).unwrap();
        match rules_at_call {
            Some(text) => std::fs::write(board.with_extension("kicad_dru"), text).unwrap(),
            None => std::fs::remove_file(board.with_extension("kicad_dru")).unwrap(),
        }
        let candidate = elsewhere.path().join("board.freerouted.kicad_pcb");
        let report_file = seen.path().join("drc-report.json");
        std::fs::write(&report_file, drc_report_json).unwrap();

        // Records the board path it was given and the rules beside it, then
        // copies the canned DRC report.
        let cli = cli::test_support::write_script(
            seen.path(),
            "drc-candidate-probe",
            &format!(
                "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 printf '%s' \"$last\" > '{seen}/board'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules' 2>/dev/null\n\
                 cp '{report}' \"$out\"\nexit 0\n",
                seen = seen.path().display(),
                report = report_file.display(),
            ),
            "@exit /b 1\r\n",
        );

        let store = Arc::new(Mutex::new(ItemStore::default()));
        let writes = Arc::new(Mutex::new(Vec::new()));
        let observed_writes = writes.clone();
        let server = spawn_kicad_holding_items(
            &board,
            vec!["", "GND", "VCC"],
            store.clone(),
            |_| {},
            move |command, held| {
                use copperpour_ipc::builders::pack_any;
                use kiapi::common::{commands as cmd, types::ItemRequestStatus};
                let name = command.type_url.rsplit('.').next().unwrap();
                match name {
                    "BeginCommit" | "CreateItems" | "DeleteItems" => {
                        observed_writes.lock().unwrap().push(name.to_string());
                    }
                    "EndCommit" => {
                        let request = cmd::EndCommit::decode(command.value.as_slice()).unwrap();
                        observed_writes
                            .lock()
                            .unwrap()
                            .push(request.action().as_str_name().into());
                        if request.action() == cmd::CommitAction::CmaDrop
                            && matches!(
                                failure,
                                ItemFailure::Create
                                    | ItemFailure::Cleanup {
                                        acknowledge_drop: false
                                    }
                            )
                        {
                            return Some(pack_any(
                                &cmd::EndCommitResponse {},
                                "test.UnrelatedResponse",
                            ));
                        }
                    }
                    _ => {}
                }
                if name == "CreateItems" && matches!(failure, ItemFailure::Create) {
                    let request = cmd::CreateItems::decode(command.value.as_slice()).unwrap();
                    assert!(request.items.len() > 1);
                    return Some(pack_any(
                        &cmd::CreateItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            created_items: request
                                .items
                                .into_iter()
                                .enumerate()
                                .map(|(i, item)| {
                                    let code = if i == 1 {
                                        cmd::ItemStatusCode::IscInvalidData
                                    } else {
                                        cmd::ItemStatusCode::IscOk
                                    };
                                    cmd::ItemCreationResult {
                                        status: Some(cmd::ItemStatus {
                                            code: code as i32,
                                            error_message: String::new(),
                                        }),
                                        item: (i != 1).then_some(item),
                                    }
                                })
                                .collect(),
                            ..Default::default()
                        },
                        "kiapi.common.commands.CreateItemsResponse",
                    ));
                }
                if matches!(failure, ItemFailure::Cleanup { .. }) && held.creates != 0 {
                    if name == "GetItems" {
                        return Some(prost_types::Any {
                            type_url: "type.googleapis.com/kiapi.common.commands.GetItemsResponse"
                                .into(),
                            value: vec![0xff],
                        });
                    }
                    if name == "DeleteItems" {
                        let request = cmd::DeleteItems::decode(command.value.as_slice()).unwrap();
                        assert_eq!(request.item_ids.len(), 3);
                        return Some(pack_any(
                            &cmd::DeleteItemsResponse {
                                status: ItemRequestStatus::IrsOk as i32,
                                deleted_items: request
                                    .item_ids
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, id)| {
                                        let status = if i == 1 {
                                            cmd::ItemDeletionStatus::IdsImmutable
                                        } else {
                                            cmd::ItemDeletionStatus::IdsOk
                                        };
                                        cmd::ItemDeletionResult {
                                            id: Some(id),
                                            status: status as i32,
                                        }
                                    })
                                    .collect(),
                                ..Default::default()
                            },
                            "kiapi.common.commands.DeleteItemsResponse",
                        ));
                    }
                }
                if !command.type_url.ends_with("SaveDocumentToString") {
                    return None;
                }
                // The live board, with the routed items once they exist.
                let contents = if held.creates == 0 {
                    SAVED.to_string()
                } else {
                    format!("{SAVED}\n")
                };
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents,
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ))
            },
        );
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: cli.to_string_lossy().into_owned(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .unwrap();
        let mut args = json!({
            "board": board,
            "ses_path": ses,
            "manifest_path": manifest,
        });
        if tool == "apply_specctra_ses" {
            args["candidate_output_path"] = json!(candidate);
        }
        if let serde_json::Value::Object(extra) = extra {
            args.as_object_mut().unwrap().extend(extra);
        }
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 589,
                "method": "tools/call",
                "params": {"name": tool, "arguments": args},
            }))
            .await
            .unwrap();
        let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
        let body = response_json(&result);
        let checked = std::fs::read_to_string(seen.path().join("board"))
            .ok()
            .map(std::path::PathBuf::from);
        let rules_seen = std::fs::read_to_string(seen.path().join("rules")).ok();
        if !result.is_error && tool == "apply_specctra_ses" {
            assert!(candidate.is_file(), "the candidate stays");
        } else if !matches!(failure, ItemFailure::None) {
            assert!(!candidate.exists());
        }
        assert_eq!(std::fs::read_to_string(&board).unwrap(), SAVED);
        assert_eq!(
            std::fs::read_to_string(board.with_extension("kicad_dru")).ok(),
            rules_at_call.map(str::to_string),
            "the project's rules are never written"
        );
        let writes = writes.lock().unwrap().clone();
        Applied {
            result,
            body,
            checked,
            rules: rules_seen,
            writes,
            candidate_written: candidate.exists(),
        }
    }

    #[tokio::test]
    async fn ses_create_rejection_with_unconfirmed_drop_keeps_item_evidence() {
        let applied = apply_with_item_failure(RULES, json!({}), ItemFailure::Create).await;
        assert!(applied.result.is_error);
        assert!(applied.checked.is_none());
        assert_eq!(applied.writes, ["BeginCommit", "CreateItems", "CMA_DROP"]);
        assert_eq!(applied.body["error"]["kind"], "ipc_outcome_unknown");
        let evidence = &applied.body["recovery"]["evidence"];
        assert_eq!(evidence["rollback"], "unconfirmed");
        assert_eq!(evidence["rejected_items"][0]["reply_index"], 1);
        assert_eq!(evidence["rejected_items"][0]["status"], "ISC_INVALID_DATA");
    }

    #[tokio::test]
    async fn ses_cleanup_drop_does_not_prove_that_the_import_was_rolled_back() {
        for acknowledge_drop in [true, false] {
            let applied = apply_with_item_failure(
                RULES,
                json!({}),
                ItemFailure::Cleanup { acknowledge_drop },
            )
            .await;
            assert!(applied.result.is_error);
            assert!(applied.checked.is_none());
            assert_eq!(
                applied.writes,
                [
                    "BeginCommit",
                    "CreateItems",
                    "CMA_COMMIT",
                    "BeginCommit",
                    "DeleteItems",
                    "CMA_DROP",
                ]
            );
            assert_eq!(applied.body["error"]["kind"], "ipc_outcome_unknown");
            let recovery = &applied.body["recovery"];
            assert_eq!(recovery["mutation_outcome"], "unknown");
            let reason = recovery["evidence"]["reason"].as_str().unwrap();
            assert!(
                reason.contains("Failed to decode protobuf Any body: failed to decode Protobuf message: invalid varint"),
                "{reason}"
            );
            let cleanup = &recovery["evidence"]["compensating_deletion"];
            assert_eq!(
                cleanup["rollback"],
                if acknowledge_drop {
                    "confirmed"
                } else {
                    "unconfirmed"
                }
            );
            assert_eq!(
                cleanup["rejected_items"],
                json!([{"kiid": "created-2", "status": "IDS_IMMUTABLE"}])
            );
            assert_eq!(
                cleanup["reported_deleted_kiids"],
                json!(["created-1", "created-3"])
            );
        }
    }

    /// #75: a manifest that records custom rules is refused before any
    /// route transaction, candidate or DRC, with the reason that the rules
    /// never reached the router.
    #[tokio::test]
    async fn a_manifest_recording_custom_rules_is_refused_before_apply() {
        let applied = apply_with_manifest_edit(
            RULES,
            json!({}),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::None,
            |manifest| manifest["supported_profile"]["custom_rules"] = true.into(),
        )
        .await;
        let body = &applied.body;
        assert!(applied.result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error");
        for text in [&body["message"], &body["error"]["reason"]] {
            let text = text.as_str().unwrap();
            assert!(
                text.contains(
                    "custom DRC rules are not carried to the router, so Copperpour cannot \
                     vouch for routes against them: the manifest records custom rules"
                ),
                "{body}"
            );
            assert!(!text.contains("routing profile"), "{body}");
        }
        assert!(applied.writes.is_empty(), "{:?}", applied.writes);
        assert!(!applied.candidate_written);
        assert!(applied.checked.is_none(), "kicad-cli never ran");
    }

    /// Pad-only custom rules, as `export_specctra_dsn` accepts them.
    const PAD_ONLY_RULES: &str = "(version 1)\n(rule \"jlc_silk_to_pad\"\n\t(condition \"A.Type == 'Pad'\")\n\t(constraint silk_clearance (min 0.15mm)))\n";

    /// The manifest edit `export_specctra_dsn` makes when it accepts
    /// `PAD_ONLY_RULES`.
    fn record_pad_only_rules(manifest: &mut serde_json::Value) {
        manifest["router_invariant_rules"] = json!({
            "rules_sha256": crate::hex::sha256_hex(PAD_ONLY_RULES.as_bytes()),
            "rules": ["jlc_silk_to_pad"],
        });
    }

    /// Serves `tool` on a project whose export accepted `PAD_ONLY_RULES`,
    /// with the rules file as `rules_at_call` by then.
    async fn serve_pad_only(tool: &str, rules_at_call: Option<&str>) -> Applied {
        serve_with_manifest_edit(
            tool,
            PAD_ONLY_RULES,
            rules_at_call,
            json!({}),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::None,
            record_pad_only_rules,
            true,
        )
        .await
    }

    /// With the rules file the export hashed, the session plans, applies,
    /// and the candidate DRC still runs under that rules file.
    #[tokio::test]
    async fn recorded_pad_only_rules_plan_and_apply_with_the_full_candidate_drc() {
        let planned = serve_pad_only("plan_specctra_ses_import", Some(PAD_ONLY_RULES)).await;
        assert!(!planned.result.is_error, "{}", planned.body);
        assert!(planned.writes.is_empty(), "{:?}", planned.writes);

        let applied = serve_pad_only("apply_specctra_ses", Some(PAD_ONLY_RULES)).await;
        let body = &applied.body;
        assert!(!applied.result.is_error, "{body}");
        assert_eq!(body["drc"]["project_rules_applied"], true, "{body}");
        assert_eq!(
            applied.rules.as_deref(),
            Some(PAD_ONLY_RULES),
            "the candidate DRC reads the rules the export accepted"
        );
    }

    /// A rules file changed since the export, or gone, refuses the plan and
    /// the apply before any route transaction, candidate or DRC.
    #[tokio::test]
    async fn recorded_pad_only_rules_refuse_a_changed_or_missing_rules_file() {
        let changed =
            format!("{PAD_ONLY_RULES}(rule \"wide\" (constraint clearance (min 0.3mm)))\n");
        for tool in ["plan_specctra_ses_import", "apply_specctra_ses"] {
            for rules_at_call in [Some(changed.as_str()), None] {
                let served = serve_pad_only(tool, rules_at_call).await;
                let body = &served.body;
                assert!(served.result.is_error, "{tool}: {body}");
                assert_eq!(body["error"]["kind"], "handler_error", "{tool}: {body}");
                for text in [&body["message"], &body["error"]["reason"]] {
                    let text = text.as_str().unwrap();
                    assert!(
                        text.contains(
                            "changed or is gone since the export, which accepted only rules \
                             [jlc_silk_to_pad]"
                        ),
                        "{tool}: {body}"
                    );
                }
                assert!(served.writes.is_empty(), "{tool}: {:?}", served.writes);
                assert!(!served.candidate_written, "{tool}");
                assert!(served.checked.is_none(), "{tool}: kicad-cli never ran");
            }
        }
    }

    #[tokio::test]
    async fn the_candidate_drc_runs_under_the_source_projects_rules() {
        let applied = apply_in_project(RULES, json!({})).await;
        let body = &applied.body;
        assert!(!applied.result.is_error, "{body}");
        assert_eq!(body["drc"]["project_rules_applied"], true, "{body}");
        assert_eq!(body["drc"]["creepage_skipped"], false, "{body}");
        // No zone on the board: nothing to refill.
        assert_eq!(
            body["zone_refill"],
            json!({"required": false, "zones": [], "remedy": null}),
            "{body}"
        );

        let checked = applied.checked.expect("kicad-cli ran");
        assert_eq!(
            checked.file_name().unwrap(),
            "board.kicad_pcb",
            "kicad-cli checks the candidate under the source board's name: {}",
            checked.display()
        );
        assert_eq!(
            applied.rules.unwrap_or_default(),
            RULES,
            "the candidate DRC reads the source project's custom rules"
        );
    }

    /// `skip_creepage` end to end: the candidate DRC reads the project's
    /// rules without the creepage constraints, every other rule kept, and
    /// the response says so.
    #[tokio::test]
    async fn skip_creepage_leaves_out_only_the_projects_creepage() {
        const WITH_CREEPAGE: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n(rule \"hv\"\n\t(constraint creepage (min 8mm)))\n";
        let applied = apply_in_project(WITH_CREEPAGE, json!({"skip_creepage": true})).await;
        let body = &applied.body;
        assert!(!applied.result.is_error, "{body}");
        assert_eq!(body["drc"]["project_rules_applied"], true, "{body}");
        assert_eq!(body["drc"]["creepage_skipped"], true, "{body}");
        let rules = applied.rules.expect("kicad-cli saw rules");
        assert!(
            rules.contains("(constraint clearance (min 40mm))"),
            "{rules}"
        );
        assert!(!rules.contains("creepage"), "{rules}");

        let applied = apply_in_project(WITH_CREEPAGE, json!({"skip_creepage": false})).await;
        assert_eq!(
            applied.body["drc"]["creepage_skipped"], false,
            "{}",
            applied.body
        );
        assert_eq!(applied.rules.as_deref(), Some(WITH_CREEPAGE));
    }

    #[tokio::test]
    async fn warning_only_drc_is_clean_and_lists_the_warning() {
        let report = json!({
            "violations": [{
                "type": "via_dangling",
                "severity": "warning",
                "description": "Via connected on one layer only",
                "items": [{
                    "description": "Via [GND] on F.Cu - B.Cu",
                    "pos": { "x": 12.5, "y": 8.0 },
                    "uuid": "11111111-1111-1111-1111-111111111111"
                }]
            }],
            "unconnected_items": [],
            "schematic_parity": []
        })
        .to_string();
        let applied = apply_in_project_with_report(RULES, json!({}), &report).await;
        let body = &applied.body;
        assert!(!applied.result.is_error, "{body}");
        assert_eq!(body["drc"]["clean"], true, "{body}");
        assert_eq!(body["drc"]["schematic_parity_violations"], 0, "{body}");
        assert_eq!(
            body["drc"].get("schematic_parity_diagnostic"),
            Some(&json!(null)),
            "{body}"
        );
        assert_eq!(body["drc"]["errors"], 0, "{body}");
        assert_eq!(body["drc"]["warnings"], 1, "{body}");
        assert_eq!(body["drc"]["violations"], 1, "{body}");
        assert_eq!(body["drc"]["shown"], 1, "{body}");
        assert_eq!(body["drc"]["truncated"], false, "{body}");
        assert_eq!(body["drc"]["findings"][0]["rule"], "via_dangling", "{body}");
        assert_eq!(body["drc"]["findings"][0]["severity"], "warning", "{body}");
        assert_eq!(
            body["drc"]["findings"][0]["pos"],
            json!({ "x": 12.5, "y": 8.0 }),
            "{body}"
        );
        assert_eq!(
            body["drc"]["findings"][0]["items"].as_array().map(Vec::len),
            Some(1),
            "{body}"
        );
    }

    /// #1373: without a schematic beside the board, kicad-cli writes an empty
    /// parity array without comparing anything. The import still succeeds;
    /// its DRC is not clean and says that parity did not run.
    #[tokio::test]
    async fn parity_that_did_not_run_is_null_and_not_clean() {
        let applied = serve_with_manifest_edit(
            "apply_specctra_ses",
            RULES,
            Some(RULES),
            json!({}),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::None,
            |_| {},
            false,
        )
        .await;
        let body = &applied.body;
        assert!(!applied.result.is_error, "{body}");
        assert_eq!(body["success"], true, "{body}");
        assert_eq!(body["drc"]["clean"], false, "{body}");
        assert_eq!(
            body["drc"].get("schematic_parity_violations"),
            Some(&json!(null)),
            "{body}"
        );
        let diagnostic = body["drc"]["schematic_parity_diagnostic"]
            .as_str()
            .unwrap_or_else(|| panic!("{body}"));
        assert!(
            diagnostic.contains("did not run the schematic parity test"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn error_drc_is_not_clean_and_lists_errors_before_warnings() {
        let report = json!({
            "violations": [
                {
                    "type": "via_dangling",
                    "severity": "warning",
                    "description": "Via connected on one layer only",
                    "items": [{
                        "description": "Via [GND] on F.Cu - B.Cu",
                        "pos": { "x": 12.5, "y": 8.0 },
                        "uuid": "11111111-1111-1111-1111-111111111111"
                    }]
                },
                {
                    "type": "clearance",
                    "severity": "error",
                    "description": "Clearance violation (netclass 'Default' clearance 0.2000 mm; actual 0.1200 mm)",
                    "items": [{
                        "description": "Track [VCC] on F.Cu",
                        "pos": { "x": 20.0, "y": 10.0 },
                        "uuid": "22222222-2222-2222-2222-222222222222"
                    }]
                }
            ],
            "unconnected_items": [],
            "schematic_parity": []
        })
        .to_string();
        let applied = apply_in_project_with_report(RULES, json!({}), &report).await;
        let body = &applied.body;
        assert!(!applied.result.is_error, "{body}");
        assert_eq!(body["drc"]["clean"], false, "{body}");
        assert_eq!(body["drc"]["errors"], 1, "{body}");
        assert_eq!(body["drc"]["warnings"], 1, "{body}");
        assert_eq!(body["drc"]["violations"], 2, "{body}");
        assert_eq!(body["drc"]["findings"][0]["rule"], "clearance", "{body}");
        assert_eq!(body["drc"]["findings"][0]["severity"], "error", "{body}");
        assert_eq!(body["drc"]["findings"][1]["rule"], "via_dangling", "{body}");
        assert_eq!(body["drc"]["findings"][1]["severity"], "warning", "{body}");
    }

    #[tokio::test]
    async fn unconnected_item_is_not_clean_and_listed_in_findings() {
        let report = json!({
            "violations": [],
            "unconnected_items": [{
                "type": "unconnected_items",
                "severity": "error",
                "description": "Items have unrouted net",
                "items": [{
                    "description": "Pad 1 [VCC] of R1",
                    "pos": { "x": 5.0, "y": 6.0 },
                    "uuid": "33333333-3333-3333-3333-333333333333"
                }]
            }],
            "schematic_parity": []
        })
        .to_string();
        let applied = apply_in_project_with_report(RULES, json!({}), &report).await;
        let body = &applied.body;
        assert!(!applied.result.is_error, "{body}");
        assert_eq!(body["drc"]["clean"], false, "{body}");
        assert_eq!(body["drc"]["errors"], 1, "{body}");
        assert_eq!(body["drc"]["warnings"], 0, "{body}");
        assert_eq!(body["drc"]["violations"], 0, "{body}");
        assert_eq!(body["drc"]["unconnected_items"], 1, "{body}");
        assert_eq!(
            body["drc"]["findings"][0]["rule"], "unconnected_items",
            "{body}"
        );
    }

    /// The four-layer board with copper zones: the served dry run says the
    /// import leaves their fills to be refilled, zone by layer and net, as the
    /// manifest and the live board both count them (#430).
    #[tokio::test]
    async fn a_board_with_zones_is_told_to_refill_them() {
        const ZONES: &str = include_str!("../../tests/fixtures/specctra_zones.kicad_pcb");
        const NATIVE: &str =
            include_str!("../../tests/fixtures/specctra_zones.native-kicad-10.dsn");
        const ZONES_SES: &str = include_str!(
            "../../tests/fixtures/specctra_zones.native-kicad-10.freerouting-2.3.0.ses"
        );
        let project = tempfile::tempdir().unwrap();
        let board = project.path().join("board.kicad_pcb");
        std::fs::write(&board, ZONES).unwrap();
        let board = board.canonicalize().unwrap();
        let mut rules = routing_rules();
        for rule in rules.values_mut() {
            rule.track_width_mm = Some(0.2);
        }
        let export = crate::specctra::adopt_native_dsn(
            crate::specctra::export_dsn(&board, ZONES, &rules).unwrap(),
            NATIVE.to_string(),
        )
        .unwrap();
        let manifest = project.path().join("board.dsn.copperpour.json");
        let ses = project.path().join("board.ses");
        std::fs::write(&manifest, export.manifest).unwrap();
        std::fs::write(&ses, ZONES_SES).unwrap();

        let store = Arc::new(Mutex::new(ItemStore::default()));
        let server = spawn_kicad_holding_items(
            &board,
            vec!["", "GND", "VCC"],
            store,
            |_| {},
            |command, _| {
                command.type_url.ends_with("SaveDocumentToString").then(|| {
                    copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            contents: ZONES.to_string(),
                            document: None,
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    )
                })
            },
        );
        let ctx = ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: server.address().to_string(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        );
        let args = json!({"board": board, "ses_path": ses, "manifest_path": manifest});
        let result = handle_plan_specctra_ses_import(&args, &ctx).await.unwrap();
        let body = response_json(&result);
        assert!(!result.is_error, "{body}");
        assert_eq!(body["mutated"], false, "{body}");
        assert_eq!(body["zone_refill"]["required"], true, "{body}");
        assert_eq!(
            body["zone_refill"]["zones"],
            json!([
                {"layer": "B.Cu", "net": "GND", "count": 1},
                {"layer": "F.Cu", "net": "GND", "count": 1},
                {"layer": "In1.Cu", "net": "GND", "count": 1},
                {"layer": "In2.Cu", "net": "VCC", "count": 1}
            ]),
            "{body}"
        );
        assert_eq!(
            body["zone_refill"]["remedy"],
            "the import does not refill zones: refill them \
             (refill_zones, or run_drc with refill_zones and sync_live_board) before judging DRC",
            "{body}"
        );
    }

    /// A non-boolean `skip_creepage` is refused before KiCad or kicad-cli is
    /// reached, and nothing is created.
    #[tokio::test]
    async fn a_non_boolean_skip_creepage_is_refused() {
        for value in [json!("yes"), json!(1), json!(null)] {
            let applied = apply_in_project(RULES, json!({"skip_creepage": value})).await;
            assert!(applied.result.is_error, "{value}: {}", applied.body);
            assert_eq!(
                applied.body["error"]["kind"], "invalid_argument",
                "{}",
                applied.body
            );
            assert_eq!(
                applied.body["error"]["field"], "skip_creepage",
                "{}",
                applied.body
            );
            assert!(applied.checked.is_none(), "{value}: kicad-cli must not run");
        }
    }
}

#[cfg(test)]
#[path = "routing_preflight_tests.rs"]
mod routing_preflight_tests;
