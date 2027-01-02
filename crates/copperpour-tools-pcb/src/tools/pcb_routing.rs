//! `pcb_routing` toolset — traces, vias, nets and diff pairs. The Specctra SES,
//! copper pour and netclass tools here are served in `autorouting`, `pcb_zones`
//! and `pcb_rules`.
//!
//! Routing operations use the KiCAD IPC API; `add_net` and `add_copper_pour`
//! use S-expression file manipulation.

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source;
use crate::tools::{ToolContext, ToolDef, invalid_arg, opt_positive_f64};
use serde_json::json;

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
                return Ok(crate::tools::ipc_unserved_result(absence, &message));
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

mod netclasses;
mod nets;
mod routing_copy;
mod specctra_ses;
mod traces;
mod tuning_profiles;
mod vias;

pub(crate) use netclasses::wildcard_matches;
pub(crate) use routing_copy::copy_on_open_board;
pub(crate) use traces::{
    NEW_COPPER_UNDONE, conflicts_result, listed_reasons, other_net_refusal, planned_track, written,
};
pub(crate) use vias::planned_via;

use netclasses::{
    handle_assign_net_to_class, handle_create_netclass, handle_delete_netclass,
    handle_get_netclasses,
};
use nets::{handle_add_net, handle_get_nets_list};
use specctra_ses::{handle_apply_specctra_ses, handle_plan_specctra_ses_import};
use traces::{
    handle_delete_trace, handle_modify_trace, handle_query_traces, handle_route_diff_pair,
    handle_route_pad_to_pad, handle_route_trace,
};
use tuning_profiles::{
    handle_delete_tuning_profile, handle_get_tuning_profiles, handle_set_tuning_profile,
};
use vias::{handle_add_via, handle_delete_via, handle_move_via, handle_query_vias};

#[cfg(test)]
#[path = "pcb_routing/tests/routing_preflight_tests.rs"]
mod routing_preflight_tests;

#[cfg(test)]
#[path = "pcb_routing/tests/net_change_tests.rs"]
mod net_change_tests;

#[cfg(test)]
#[path = "pcb_routing/tests/zone_net_format_tests.rs"]
mod zone_net_format_tests;

#[cfg(test)]
#[path = "pcb_routing/tests/query_routing_tests.rs"]
mod query_routing_tests;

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
                "Route a trace segment between two points on a copper layer via KiCad IPC. A track \
                 that would touch a pad, via, track or arc of another net is refused as plan_blocked \
                 before writing, and so is one on a net that would touch a pad \
                 with no net; a via, track or arc with no net is not refused. If \
                 KiCad still stores it, or other copper, on another net, all of \
                 it is undone in a second commit and the call \
                 fails with plan_blocked naming each, or ipc_outcome_unknown when that is not \
                 confirmed."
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
                "Route a direct trace between two pads of named components via KiCad IPC: one straight \
                 track when the pads line up, else an L drawn horizontal first. Both pads must be on \
                 net_name: a pad on another net or with no net is refused as plan_blocked. Before \
                 writing, the track is tested against the live board's copper: if it would touch a \
                 pad, via, track or arc of another net, or a pad with no net, the L drawn vertical \
                 first is tried, and if every path would, nothing is written and the call is \
                 refused as plan_blocked, naming each conflict of the first path. Only contact is \
                 tested, not clearance, holes, zones or rule areas; route_trace draws a path you \
                 choose. The answer names the path drawn and carries copper_check."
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
                 A via that would touch copper of another net is refused as plan_blocked before \
                 writing, and so is one on a net that would touch a pad with no net; a via, track \
                 or arc with no net is not refused. \
                 The via is read back and the response reports the net KiCad actually stored. KiCad \
                 gives connected copper one net: if it stores the via, or any track, arc or via it \
                 joins, on another net, the via is removed, the rest is put back and the call fails \
                 with plan_blocked naming each, or ipc_outcome_unknown when that is not confirmed."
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
             net, drill, size and layers. Contact with copper of another net or a pad with no \
             net is refused before the move, as add_via does. The result is read back. KiCad \
             gives connected copper one net: if it stores the via, or any track, arc or via it \
             joins, on another net, all of it is put back and the call fails with plan_blocked \
             naming each, or ipc_outcome_unknown when that is not confirmed.",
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
                 or the board has no such net or copper layer. KiCad gives connected copper \
                 the net of the pads it reaches: if it stores the segment, or any track, arc or \
                 via, on another net, all of it is put back in a second commit and the call \
                 fails with plan_blocked naming each, or ipc_outcome_unknown when that \
                 copper changed again first or the put-back is not confirmed."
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
            "route_differential_pair",
            zone_refill_remedy!(routing
                "Route a differential pair (two parallel traces with a specified gap). Contact with \
                 copper of another net or a pad with no net is refused, and a net change by KiCad \
                 undone, as route_trace does."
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
        super::verification::copy_routing_pattern_tool(),
    ]
}

/// The Specctra SES import, served in the `autorouting` toolset.
pub(super) fn specctra_ses_tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "plan_specctra_ses_import",
            "Validate a Freerouting Specctra SES against its revision-bound Copperpour manifest and the exact live KiCad board. Returns every track and via that would be created; never mutates or saves the board. Segments whose ends a DSN writes as the same point are left out of tracks and reported in dropped_tracks and dropped_track_count.",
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
            "Apply a fully validated Freerouting SES to the exact live KiCad board as one undo transaction, without saving over the source. Creates a new candidate .kicad_pcb, proves IPC read-back counts, and runs KiCad DRC on it under the source project's netclasses and custom rules before committing. When the candidate DRC reports that schematic parity did not run, drc.schematic_parity_violations is null, drc.schematic_parity_diagnostic says why when known, and drc.clean is false. It never creates, changes, deletes or refills a copper zone: when the board has zones, zone_refill.required is true, and the DRC ran on the fills as exported; refill them afterwards (refill_zones, or run_drc with refill_zones and sync_live_board). Segments whose ends a DSN writes as the same point are left out and counted in dropped_track_count.",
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
    ]
}

/// `add_copper_pour`, served in the `pcb_zones` toolset.
pub(super) fn copper_pour_tool() -> ToolDef {
    tool!(
        "add_copper_pour",
        "Alias of add_zone, kept for compatibility: identical arguments, \
         defaults and behaviour. Adds a copper fill zone polygon on a layer/net, trying \
         KiCAD IPC first and falling back to an S-expression file insert (with a warning) \
         only when no live KiCAD answers.",
        crate::tools::pcb_board::zone_schema(),
        |args, ctx| async move { handle_add_copper_pour(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback)
}

/// The netclass tools, served in the `pcb_rules` toolset.
pub(super) fn netclass_tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "create_netclass",
            "Create or update a netclass in the project's design rules. Sets it in \
             the project KiCad holds open with this board, unsaved ('source': 'ipc'); \
             KiCad writes it to the .kicad_pro when it saves the board or the PCB \
             Editor closes. Otherwise writes net_settings in the sibling .kicad_pro \
             (where KiCad keeps netclasses since v7). The board file is never touched. \
             Requires the project file to exist. Refuses that write while a KiCad \
             program holds the project (its ~<project>.kicad_pro.lck), because Eeschema \
             rewrites the project file from its own copy when it saves, and refuses \
             'Default' while KiCad holds the board. An update changes only \
             the settings you name. 'tuning_profile' names one of the project's \
             profiles (set_tuning_profile), which is what KiCad's length and skew \
             rules in ps measure by. Writes nothing when the class would end up \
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
                    "diff_pair_via_gap": { "type": "number", "exclusiveMinimum": 0, "description": "Differential-pair via gap in mm; a named class never inherits the Default's" },
                    "tuning_profile":    { "type": "string", "description": "Tuning profile the class names; \"\" clears it, omitted keeps it" }
                },
                "required": ["board", "name"]
            }),
            |args, ctx| async move { handle_create_netclass(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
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
             Default rather than setting itself, and 'tuning_profile' the profile \
             KiCad takes the class's delays from; 'missing_fields' on the \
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
    ]
}

/// The tuning profile tools, served in the `pcb_rules` toolset.
pub(super) fn tuning_profile_tools() -> Vec<ToolDef> {
    let number = |description: &str| {
        json!({ "type": "number", "minimum": 0, "maximum": tuning_profiles::MAX_VALUE,
                "description": description })
    };
    let layer = |description: &str| json!({ "type": "string", "description": description });
    let board = |what: &str| {
        json!({ "type": "string",
                "description": format!("Path to .kicad_pcb file; the sibling .kicad_pro is {what}") })
    };
    vec![
        tool!(
            "get_tuning_profiles",
            "Read the project's tuning profiles from the saved .kicad_pro, in mm and \
             ps: each profile's layers, via delays, the netclasses naming it and the \
             board's copper layers it gives no delay, where KiCad counts 0. 'missing' \
             lists netclasses naming a profile the project does not have.",
            json!({
                "type": "object",
                "properties": { "board": board("read") },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_tuning_profiles(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::SavedSnapshot),
        tool!(
            "set_tuning_profile",
            "Create a tuning profile in the project's .kicad_pro, or replace the whole \
             profile of that exact name. KiCad's length and skew rules in ps measure a \
             net by the profile its netclass names (create_netclass tuning_profile); \
             a track on a layer without an entry adds no delay. A width also becomes \
             KiCad's track width for the class on that layer; in a differential \
             profile only beside a gap, which becomes the pair gap, and for pairs \
             alone. Refuses while KiCad holds the board or the project.",
            json!({
                "type": "object",
                "properties": {
                    "board": board("edited"),
                    "name": { "type": "string", "minLength": 1, "description": "Profile name" },
                    "type": { "type": "string", "enum": ["single", "differential"] },
                    "layers": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "layer": layer("Signal layer, e.g. F.Cu"),
                                "delay_ps_per_mm": number("Propagation delay of a track"),
                                "width_mm": number("Track width; 0 sets none"),
                                "gap_mm": number("Differential gap; 0 sets none"),
                                "top_reference": layer("Reference layer above"),
                                "bottom_reference": layer("Reference layer below")
                            },
                            "required": ["layer", "delay_ps_per_mm"]
                        }
                    },
                    "target_impedance_ohm": { "type": "number", "minimum": 0, "default": 0 },
                    "time_domain": { "type": "boolean", "default": true, "description": "false makes KiCad count no track or via delay" },
                    "via_delay_ps_per_mm": number("Delay of a via per mm of the stackup it crosses"),
                    "via_overrides": {
                        "type": "array",
                        "description": "Fixed via delays, by the layers the route changes between and the via's span",
                        "items": {
                            "type": "object",
                            "properties": {
                                "signal_from": layer("Route's layer on one side"),
                                "signal_to": layer("Route's layer on the other"),
                                "via_from": layer("Via's first layer"),
                                "via_to": layer("Via's last layer"),
                                "delay_ps": number("Delay of the via")
                            },
                            "required": ["signal_from", "signal_to", "via_from", "via_to", "delay_ps"]
                        }
                    }
                },
                "required": ["board", "name", "type", "layers"]
            }),
            |args, ctx| async move { handle_set_tuning_profile(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "delete_tuning_profile",
            "Delete a tuning profile from the project's .kicad_pro. Refused while a \
             netclass names it, and while KiCad holds the board or the project.",
            json!({
                "type": "object",
                "properties": {
                    "board": board("edited"),
                    "name": { "type": "string", "description": "Profile to delete" }
                },
                "required": ["board", "name"]
            }),
            |args, ctx| async move { handle_delete_tuning_profile(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

/// Validate caller-selected routing state on the exact board that will be written.
/// Domain refusals are values, so the IPC wrapper cannot misclassify them as transport errors.
fn routing_preflight(
    client: &copperpour_ipc::client::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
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
                format!(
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
                format!("the board has no net '{name}'. The board is unchanged."),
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

fn optional_str_arg(
    args: &serde_json::Value,
    field: &str,
) -> Result<Option<String>, CallToolResult> {
    match &args[field] {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(value) => Ok(Some(value.clone())),
        _ => Err(invalid_arg(field, "must be a string")),
    }
}

/// Run a read-only live-board IPC query against the bound document for
/// `args["board"]`, typing `AS_BUSY` and `AS_NOT_READY` refusals as
/// `editor_unavailable` with read-only recovery guidance instead of a generic
/// `handler_error`.
async fn query_live_board<T, F>(
    tool: &str,
    args: &serde_json::Value,
    ctx: &ToolContext,
    f: F,
) -> anyhow::Result<Result<T, CallToolResult>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
{
    let requested_board = crate::tools::get_path(args, "board")?;
    match crate::tools::with_bound_board_ipc_classified(ctx, &requested_board, f).await? {
        Ok(crate::tools::BoardBinding::Bound(value)) => Ok(Ok(value)),
        Ok(crate::tools::BoardBinding::Unserved { absence, message }) => {
            Ok(Err(crate::tools::ipc_unserved_result(absence, &message)))
        }
        Err(failure) => Ok(Err(ipc_read_failure_result(tool, failure))),
    }
}

fn ipc_read_failure_result(tool: &str, failure: copperpour_ipc::IpcFailure) -> CallToolResult {
    unready_result(tool, "read the live board", failure)
        .unwrap_or_else(crate::tools::ipc_failure_result)
}

/// `editor_unavailable` with retry-safe recovery when KiCad answered one of
/// [`crate::tools::pcb_board::UNREADY_STATUSES`], so `tool` could not
/// `action` and KiCad kept no change; any other failure is handed back.
pub(crate) fn unready_result(
    tool: &str,
    action: &str,
    failure: copperpour_ipc::IpcFailure,
) -> Result<CallToolResult, copperpour_ipc::IpcFailure> {
    if let copperpour_ipc::IpcFailure::Rejected {
        message,
        status: Some(status),
    } = &failure
        && crate::tools::pcb_board::UNREADY_STATUSES.contains(&status.as_str())
    {
        let (cause_text, advice) = crate::tools::pcb_board::unready(status);
        let cause = if status == "AS_NOT_READY" {
            "kicad_not_ready"
        } else {
            "kicad_api_rejection"
        };
        let recovery = crate::mcp::error::RecoveryGuidance {
            cause: cause.to_string(),
            observed: format!(
                "{cause_text} ({status}) and could not serve {tool}. The board was not modified."
            ),
            evidence: json!({ "message": message, "status": status }),
            mutation_outcome: "none".to_string(),
            retry_safe: true,
            retry_prerequisites: vec![advice.to_string()],
            next_steps: vec![
                crate::mcp::error::RecoveryStep {
                    actor: "user".to_string(),
                    action: advice.to_string(),
                    tool: None,
                },
                crate::mcp::error::RecoveryStep {
                    actor: "agent".to_string(),
                    action: format!("Retry {tool} once KiCad is ready."),
                    tool: Some(tool.to_string()),
                },
            ],
            troubleshooting_url: None,
        };
        return Ok(CallToolResult::error_kind_with_recovery(
            crate::mcp::error::ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: message.clone(),
            },
            format!("{cause_text} ({status}), so {tool} could not {action}: {message}. {advice}"),
            recovery,
        ));
    }
    Err(failure)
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

#[cfg(test)]
pub const EXPECTED_ROUTING_REFILL_REMEDY: &str = "This tool does not refill zones. If the board has copper zones, refill them \
     (refill_zones, or run_drc with refill_zones and sync_live_board) before judging DRC.";
